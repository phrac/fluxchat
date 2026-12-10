use matrix_sdk::{
    room::{edit::EditedContent, MessagesOptions},
    ruma::events::{
        reaction::ReactionEventContent,
        relation::Annotation,
        room::{
            message::{MessageType, Relation, RoomMessageEventContent, RoomMessageEventContentWithoutRelation},
            pinned_events::RoomPinnedEventsEventContent,
            member::MembershipState,
        },
        AnySyncTimelineEvent, AnySyncStateEvent, AnySyncMessageLikeEvent, SyncStateEvent, SyncMessageLikeEvent,
    },
    RoomMemberships,
};
use std::collections::HashMap;

use crate::error::AppError;
use crate::models::*;
use crate::rooms::parse_room_id;

/// Default number of messages to load per page.
const MESSAGE_PAGE_SIZE: u32 = 20;

/// Extract body, formatted HTML, and image MXC from a message type.
pub(crate) fn extract_message_content(msgtype: &MessageType) -> (String, Option<String>, Option<String>) {
    match msgtype {
        MessageType::Text(t) => (t.body.clone(), t.formatted.as_ref().map(|f| f.body.clone()), None),
        MessageType::Image(img) => {
            let mxc = match &img.source {
                matrix_sdk::ruma::events::room::MediaSource::Plain(uri) => Some(uri.to_string()),
                matrix_sdk::ruma::events::room::MediaSource::Encrypted(enc) => Some(enc.url.to_string()),
            };
            (img.body.clone(), None, mxc)
        }
        MessageType::Notice(t) => (t.body.clone(), t.formatted.as_ref().map(|f| f.body.clone()), None),
        MessageType::Emote(t) => (t.body.clone(), t.formatted.as_ref().map(|f| format!("* {}", f.body)), None),
        MessageType::Video(vid) => {
            let mxc = match &vid.source {
                matrix_sdk::ruma::events::room::MediaSource::Plain(uri) => Some(uri.to_string()),
                matrix_sdk::ruma::events::room::MediaSource::Encrypted(enc) => Some(enc.url.to_string()),
            };
            (vid.body.clone(), None, mxc)
        }
        MessageType::Audio(a) => (a.body.clone(), None, None),
        MessageType::File(f) => (f.body.clone(), None, None),
        _ => (format!("[{}]", msgtype.msgtype()), None, None),
    }
}

fn extract_reply_info(relates_to: &Option<Relation<RoomMessageEventContentWithoutRelation>>) -> Option<String> {
    match relates_to {
        Some(Relation::Reply(reply)) => Some(reply.in_reply_to.event_id.to_string()),
        Some(Relation::Thread(thread)) => thread.in_reply_to.as_ref().map(|r| r.event_id.to_string()),
        _ => None,
    }
}

/// Fetch a page of messages from a room using the REST messages API.
pub async fn get_room_messages(client: &matrix_sdk::Client, room_id: &str, from_token: Option<&str>) -> Result<PaginatedMessages, AppError> {
    let room_id = parse_room_id(room_id)?;
    let room = client.get_room(&room_id).ok_or(AppError::RoomNotFound(room_id.to_string()))?;

    let mut options = MessagesOptions::backward();
    options.limit = MESSAGE_PAGE_SIZE.into();
    if let Some(token) = from_token { options.from = Some(token.to_string()); }

    let response = room.messages(options).await?;

    // Collect reactions
    let mut reaction_map: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for event in &response.chunk {
        if let Ok(AnySyncTimelineEvent::MessageLike(AnySyncMessageLikeEvent::Reaction(SyncMessageLikeEvent::Original(reaction)))) = event.raw().deserialize() {
            reaction_map.entry(reaction.content.relates_to.event_id.to_string())
                .or_default().push((reaction.content.relates_to.key.clone(), reaction.sender.to_string()));
        }
    }

    let mut member_cache: HashMap<String, (String, Option<String>)> = HashMap::new();
    let mut messages = Vec::new();

    for event in &response.chunk {
        let deserialized = match event.raw().deserialize() { Ok(ev) => ev, Err(_) => continue };

        // State events (membership)
        if let AnySyncTimelineEvent::State(AnySyncStateEvent::RoomMember(SyncStateEvent::Original(member_ev))) = &deserialized {
            let action = match member_ev.content.membership {
                MembershipState::Join => if member_ev.prev_content().map(|p| &p.membership) == Some(&MembershipState::Invite) { "accepted the invitation" } else { "joined the room" },
                MembershipState::Leave => if member_ev.state_key.as_str() == member_ev.sender.as_str() { "left the room" } else { "was removed" },
                MembershipState::Invite => "was invited",
                MembershipState::Ban => "was banned",
                _ => "",
            };
            if !action.is_empty() {
                let name = member_ev.content.displayname.as_deref().unwrap_or(member_ev.state_key.as_str());
                let body = if member_ev.state_key.as_str() != member_ev.sender.as_str() && !action.starts_with("accepted") && !action.starts_with("joined") {
                    format!("{} {} {}", member_ev.sender, action.trim_start_matches("was "), name)
                } else { format!("{} {}", name, action) };
                messages.push(MessageInfo {
                    event_id: format!("~state-{}", member_ev.event_id), sender: String::new(), sender_name: String::new(),
                    body, formatted_body: None, transformed_body: None, image_mxc: None, reactions: Vec::new(),
                    reply_to_id: None, reply_to_sender: None, reply_to_body: None,
                    timestamp: member_ev.origin_server_ts.as_secs().into(), avatar_url: None,
                    ..Default::default()
                });
            }
        }

        // Messages
        if let AnySyncTimelineEvent::MessageLike(AnySyncMessageLikeEvent::RoomMessage(SyncMessageLikeEvent::Original(msg))) = deserialized {
            let (body, formatted_body, image_mxc) = extract_message_content(&msg.content.msgtype);

            let sender_key = msg.sender.to_string();
            let (sender_name, avatar_url) = if let Some(cached) = member_cache.get(&sender_key) {
                cached.clone()
            } else {
                let member = room.get_member_no_sync(&msg.sender).await.ok().flatten();
                let name = member.as_ref().and_then(|m| m.display_name().map(|s| s.to_string())).unwrap_or_else(|| msg.sender.to_string());
                let avatar = member.as_ref().and_then(|m| m.avatar_url()).map(|mxc| mxc.to_string());
                member_cache.insert(sender_key, (name.clone(), avatar.clone()));
                (name, avatar)
            };

            let reply_to_id = extract_reply_info(&msg.content.relates_to);
            let event_id_str = msg.event_id.to_string();
            let reactions = if let Some(raw) = reaction_map.get(&event_id_str) {
                let mut by_emoji: HashMap<String, (u32, Vec<String>)> = HashMap::new();
                for (emoji, sender) in raw { let e = by_emoji.entry(emoji.clone()).or_insert((0, Vec::new())); e.0 += 1; e.1.push(sender.clone()); }
                by_emoji.into_iter().map(|(emoji, (count, users))| ReactionInfo { emoji, count, users }).collect()
            } else { Vec::new() };

            messages.push(MessageInfo {
                event_id: event_id_str, sender: msg.sender.to_string(), sender_name, body, formatted_body,
                transformed_body: None, // Will be populated by UI if needed
                image_mxc,
                reactions, reply_to_id, reply_to_sender: None, reply_to_body: None,
                timestamp: msg.origin_server_ts.as_secs().into(), avatar_url,
                ..Default::default()
            });
        }
    }
    Ok(PaginatedMessages { messages, end_token: response.end })
}

/// Send a text message to a room.
pub async fn send_message(client: &matrix_sdk::Client, room_id: &str, body: &str) -> Result<String, AppError> {
    let room_id_parsed = parse_room_id(room_id)?;
    let room = client.get_room(&room_id_parsed).ok_or(AppError::RoomNotFound(room_id.to_string()))?;

    // Handle /me emotes — strip prefix and send as emote message type
    if let Some(emote_body) = body.strip_prefix("/me ") {
        let content = build_emote_content(&room, emote_body).await;
        let result = room.send(content).await.map_err(|e| AppError::Other(format!("Failed to send: {e}")))?;
        return Ok(result.response.event_id.to_string());
    }

    let content = build_message_content(&room, body).await;
    let result = room.send(content).await.map_err(|e| AppError::Other(format!("Failed to send: {e}")))?;
    Ok(result.response.event_id.to_string())
}

/// A message from raw HTML (the /html command). Send it with
/// `timeline::send_content`, so it lands in the view it was typed in.
pub fn html_message(html: &str) -> RoomMessageEventContent {
    // Strip HTML tags for the plain-text body fallback
    let plain = html.replace("<br>", "\n").replace("<br/>", "\n").replace("<br />", "\n");
    let mut plain_stripped = String::with_capacity(plain.len());
    let mut in_tag = false;
    for c in plain.chars() {
        if c == '<' { in_tag = true; }
        else if c == '>' { in_tag = false; }
        else if !in_tag { plain_stripped.push(c); }
    }
    let plain = plain_stripped;
    RoomMessageEventContent::text_html(&plain, html)
}


/// Report a message to the homeserver.
pub async fn report_message(client: &matrix_sdk::Client, room_id: &str, event_id: &str, reason: &str) -> Result<(), AppError> {
    use matrix_sdk::ruma::api::client::room::report_content;
    let rid = parse_room_id(room_id)?;
    let eid = matrix_sdk::ruma::EventId::parse(event_id).map_err(|_| AppError::Other("Invalid event ID".into()))?;
    let mut request = report_content::v3::Request::new(rid, eid);
    request.reason = Some(reason.to_string());
    client.send(request).await.map_err(|e| AppError::Other(format!("Report failed: {e}")))?;
    Ok(())
}

/// A location message (MSC3488). Send it with `timeline::send_content`.
pub fn location_message(geo_uri: &str) -> RoomMessageEventContent {
    use matrix_sdk::ruma::events::room::message::LocationMessageEventContent;
    let body = format!("Location: {geo_uri}");
    RoomMessageEventContent::new(
        matrix_sdk::ruma::events::room::message::MessageType::Location(
            LocationMessageEventContent::new(body, geo_uri.to_string()),
        ),
    )
}

/// Build message content with mention resolution, markdown formatting,
/// and MSC3952 intentional mentions (m.mentions).
/// Build emote content (for /me commands). Uses m.emote msgtype.
pub async fn build_emote_content(_room: &matrix_sdk::Room, body: &str) -> RoomMessageEventContent {
    // (`*` alone too: an emote with only `*italics*` went out as plain text.)
    let has_markdown = body.contains('*') || body.contains('`') || body.contains("~~");

    

    if has_markdown {
        let escaped = html_escape(body);
        let html = simple_markdown(&escaped);
        if html != escaped {
            let final_html = newlines_to_br(&html);
            RoomMessageEventContent::emote_html(body, &final_html)
        } else {
            RoomMessageEventContent::emote_plain(body)
        }
    } else {
        RoomMessageEventContent::emote_plain(body)
    }
}

pub async fn build_message_content(room: &matrix_sdk::Room, body: &str) -> RoomMessageEventContent {
    // Only attempt mention resolution if body contains @
    let has_mentions = body.contains('@');
    if !has_mentions && !may_have_markdown(body) {
        return RoomMessageEventContent::text_plain(body);
    }

    let mut members: Vec<(String, String)> = Vec::new();
    if has_mentions {
        // Use tokio timeout to prevent hanging
        let members_result = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            room.members(matrix_sdk::RoomMemberships::JOIN),
        ).await;
        if let Ok(Ok(found)) = members_result {
            members = found.iter()
                .map(|m| {
                    // A blank display name is no name: they go by their localpart.
                    let name = m.display_name().filter(|n| !n.trim().is_empty())
                        .unwrap_or(m.user_id().localpart());
                    (name.to_string(), m.user_id().to_string())
                })
                .collect();
        }
    }

    let formatted = format_message(body, &members);
    let mut content = match &formatted.html {
        Some(html) => RoomMessageEventContent::text_html(body, html),
        None => RoomMessageEventContent::text_plain(body),
    };

    // Set m.mentions (MSC3952 intentional mentions)
    if !formatted.user_ids.is_empty() || formatted.room {
        let mut mentions = matrix_sdk::ruma::events::Mentions::with_user_ids(formatted.user_ids);
        mentions.room = formatted.room;
        content.mentions = Some(mentions);
    }

    content
}

/// Whether `body` has anything the markdown passes might format. A lone `*`
/// counts: `*italic*` with no other markup in the message went out as plain
/// text (the composer's italic button included).
fn may_have_markdown(body: &str) -> bool {
    body.contains('*') || body.contains('`') || body.contains("~~")
        || body.lines().any(parse_heading_line_is_heading)
}

/// A typed message, formatted.
struct Formatted {
    /// The formatted body; `None` when the message is just its text.
    html: Option<String>,
    /// Who it mentions (`m.mentions`).
    user_ids: std::collections::BTreeSet<matrix_sdk::ruma::OwnedUserId>,
    /// It mentions `@room`.
    room: bool,
}

/// Format a typed message: mentions of `members` (display name, user ID)
/// as links, then markdown.
fn format_message(body: &str, members: &[(String, String)]) -> Formatted {
    // Everything below builds HTML, so the raw text must be escaped first —
    // otherwise `Vec<u8>` or `a < b` corrupt the formatted body.
    // Code comes out first: neither mentions nor formatting apply inside it.
    let (mut html, code) = stash_code(&html_escape(body));
    let mut changed = !code.is_empty();
    let mut user_ids = std::collections::BTreeSet::new();
    let mut room = false;

    // Resolve @mentions
    if body.contains('@') {
        // Whole word: "@roommate" isn't a room ping. Looked for where the
        // other mentions are, outside code: `@room` quoted in backticks
        // pinged everyone.
        room = replace_mention(&html, "@room", "").is_some();

        // A member without a name can't be mentioned by it: "@" + nothing
        // matched every lone "@" in the message ("see you @ 5").
        let mut member_names: Vec<&(String, String)> = members.iter()
            .filter(|(name, _)| !name.trim().is_empty())
            .collect();
        member_names.sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));

        for (display_name, user_id) in member_names {
            let display_name = html_escape(display_name);
            let mention = format!("@{display_name}");
            let encoded_uid = user_id.replace('@', "%40").replace(':', "%3A");
            let link = format!(
                "<a href=\"https://matrix.to/#/{encoded_uid}\">{display_name}</a>"
            );
            // Whole words only: "@Al" mustn't ping Al inside "@Alexander"
            // or "me@Alpha.com".
            if let Some(replaced) = replace_mention(&html, &mention, &link) {
                html = replaced;
                changed = true;
                // Track for m.mentions (MSC3952)
                if let Ok(uid) = matrix_sdk::ruma::UserId::parse(user_id) {
                    user_ids.insert(uid);
                }
            }
        }
    }

    // Markdown
    if may_have_markdown(body) {
        let before = html.clone();
        html = inline_markdown(&html);
        if html != before {
            changed = true;
        }
    }
    let html = restore_code(&html, &code);

    Formatted { html: changed.then(|| newlines_to_br(&html)), user_ids, room }
}

/// Returns true if a line is an ATX-style heading (`#` ... `######` followed by space).
fn parse_heading_line_is_heading(line: &str) -> bool {
    let hashes = line.chars().take_while(|c| *c == '#').count();
    (1..=6).contains(&hashes) && line[hashes..].starts_with(' ')
}

/// Wrap heading lines (`# ` ... `###### `) in `<hN>` tags. Skips lines inside `<pre>` blocks.
fn apply_headings(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_pre = false;
    let mut first = true;
    for line in text.split('\n') {
        if !first {
            out.push('\n');
        }
        first = false;
        if !in_pre && parse_heading_line_is_heading(line) {
            let level = line.chars().take_while(|c| *c == '#').count();
            let rest = &line[level + 1..];
            out.push_str(&format!("<h{level}>{rest}</h{level}>"));
        } else {
            out.push_str(line);
        }
        if line.contains("<pre") {
            in_pre = true;
        }
        if line.contains("</pre>") {
            in_pre = false;
        }
    }
    out
}

/// Brackets a stashed code span's index in the text (private-use characters,
/// which no later pass treats as markup or as part of a word).
const CODE_OPEN: char = '\u{e000}';
const CODE_CLOSE: char = '\u{e001}';

/// Turn ``` fences and `inline code` into their HTML and swap each for a
/// placeholder, so the mention, bold, strike, italic and heading passes can't
/// reach inside code: `a ** b ** c` in a block lost its asterisks and gained
/// a `<strong>`, and "`*.rs` and `*.toml`" came out with mis-nested tags. A
/// fence's first line, when it's one word, is its language.
fn stash_code(text: &str) -> (String, Vec<String>) {
    let mut code: Vec<String> = Vec::new();
    let mut result = text.to_string();
    let mut stash = |html: String| {
        code.push(html);
        format!("{CODE_OPEN}{}{CODE_CLOSE}", code.len() - 1)
    };
    // Code blocks (``` ... ```)
    while let Some(start) = result.find("```") {
        let Some(end) = result[start + 3..].find("```") else { break };
        let inner = &result[start + 3..start + 3 + end];
        let is_language = |tag: &str| !tag.is_empty()
            && tag.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '_' | '#' | '.'));
        let (language, body) = match inner.split_once('\n') {
            Some((first, rest)) if is_language(first.trim()) => (Some(first.trim()), rest),
            Some((first, rest)) if first.trim().is_empty() => (None, rest),
            _ => (None, inner),
        };
        let body = body.strip_suffix('\n').unwrap_or(body);
        let html = match language {
            Some(language) => format!("<pre><code class=\"language-{language}\">{body}</code></pre>"),
            None => format!("<pre><code>{body}</code></pre>"),
        };
        let token = stash(html);
        result = format!("{}{}{}", &result[..start], token, &result[start + 6 + end..]);
    }
    // Inline code (` ... `)
    let mut from = 0;
    while let Some(start) = result[from..].find('`').map(|i| from + i) {
        // Backticks side by side hold no code. Mostly they're a fence that
        // was never closed: taken as an empty span (and an opening one),
        // "```js" reached everyone else as "`js".
        let run = result[start..].bytes().take_while(|b| *b == b'`').count();
        if run > 1 {
            from = start + run;
            continue;
        }
        let Some(end) = result[start + 1..].find('`') else { break };
        let token = stash(format!("<code>{}</code>", &result[start + 1..start + 1 + end]));
        result = format!("{}{}{}", &result[..start], token, &result[start + 2 + end..]);
        from = start + token.len();
    }
    (result, code)
}

/// Put stashed code back where its placeholders are.
fn restore_code(text: &str, code: &[String]) -> String {
    if code.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(CODE_OPEN) {
        let after = &rest[start + CODE_OPEN.len_utf8()..];
        let stashed = after.find(CODE_CLOSE)
            .and_then(|end| after[..end].parse::<usize>().ok().and_then(|i| code.get(i)).map(|html| (html, end)));
        out.push_str(&rest[..start]);
        match stashed {
            Some((html, end)) => {
                out.push_str(html);
                rest = &after[end + CODE_CLOSE.len_utf8()..];
            }
            // Not one of ours: keep the character.
            None => {
                out.push(CODE_OPEN);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Line breaks as `<br>`, except inside `<pre>` (code keeps its newlines) and
/// right around one (a block already breaks the line).
fn newlines_to_br(html: &str) -> String {
    let mut out = String::with_capacity(html.len() + 16);
    let mut rest = html;
    while let Some(start) = rest.find("<pre>") {
        let end = rest[start..].find("</pre>").map(|e| start + e + "</pre>".len()).unwrap_or(rest.len());
        let before = &rest[..start];
        out.push_str(&before.strip_suffix('\n').unwrap_or(before).replace('\n', "<br>"));
        out.push_str(&rest[start..end]);
        rest = &rest[end..];
        rest = rest.strip_prefix('\n').unwrap_or(rest);
    }
    out.push_str(&rest.replace('\n', "<br>"));
    out
}

fn simple_markdown(text: &str) -> String {
    let (text, code) = stash_code(text);
    restore_code(&inline_markdown(&text), &code)
}

/// Bold, strike, italics and headings (code is stashed away by now).
fn inline_markdown(text: &str) -> String {
    let mut result = text.to_string();
    // Bold (**...**)
    while let Some(start) = result.find("**") {
        if let Some(end) = result[start + 2..].find("**") {
            let bold = &result[start + 2..start + 2 + end];
            let replacement = format!("<strong>{bold}</strong>");
            result = format!("{}{}{}", &result[..start], replacement, &result[start + 4 + end..]);
        } else {
            break;
        }
    }
    // Strikethrough (~~...~~)
    while let Some(start) = result.find("~~") {
        if let Some(end) = result[start + 2..].find("~~") {
            let strike = &result[start + 2..start + 2 + end];
            let replacement = format!("<del>{strike}</del>");
            result = format!("{}{}{}", &result[..start], replacement, &result[start + 4 + end..]);
        } else {
            break;
        }
    }
    // Italic (*...*) — after bold so `**` pairs are already consumed.
    result = apply_italics(&result);
    // Headings (`# ` … `###### ` at line start) — applied last so we can skip <pre> regions
    result = apply_headings(&result);
    result
}

/// Escape `&`, `<`, `>` and `"` for safe inclusion in a formatted body.
pub fn html_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

/// Replace each `mention` (`@Name`) that stands as its own word: not preceded
/// by a word character (so not inside an email address) and not followed by
/// one (so `@Al` doesn't match `@Alexander`). None if nothing matched.
fn replace_mention(text: &str, mention: &str, link: &str) -> Option<String> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut found = false;
    while let Some(i) = rest.find(mention) {
        // The character right before the match (in what's already emitted
        // if the match starts this chunk).
        let before = rest[..i].chars().last().or_else(|| out.chars().last());
        let before_ok = before.is_none_or(|c| !is_word(c));
        let after = &rest[i + mention.len()..];
        let after_ok = after.chars().next().is_none_or(|c| !is_word(c));
        out.push_str(&rest[..i]);
        if before_ok && after_ok {
            out.push_str(link);
            found = true;
        } else {
            out.push_str(mention);
        }
        rest = after;
    }
    out.push_str(rest);
    found.then_some(out)
}

/// Wrap `*text*` in `<em>`. Requires non-space characters directly inside
/// the markers and no newline between them, so `5 * 3 * 2` is left alone.
fn apply_italics(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'*' {
            let inner_ok = |b: u8| !b.is_ascii_whitespace() && b != b'*';
            if let Some(len) = text[i + 1..].find('*') {
                let inner = &text[i + 1..i + 1 + len];
                if len > 0
                    && inner_ok(inner.as_bytes()[0])
                    && inner_ok(inner.as_bytes()[len - 1])
                    && !inner.contains('\n')
                {
                    out.push_str("<em>");
                    out.push_str(inner);
                    out.push_str("</em>");
                    i += len + 2;
                    continue;
                }
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_user_the_server_has_no_presence_for_is_left_alone_for_a_while() {
        let now = std::time::Instant::now();
        let bot = "@presence-test-bot:example.org";
        assert!(!presence_unknown(bot, now));
        note_presence_unknown(bot, now);
        assert!(presence_unknown(bot, now));
        assert!(presence_unknown(bot, now + PRESENCE_UNKNOWN_FOR - std::time::Duration::from_secs(1)));
        assert!(!presence_unknown("@presence-test-someone:example.org", now));
        // Asked again once the wait is over (and the entry is gone).
        assert!(!presence_unknown(bot, now + PRESENCE_UNKNOWN_FOR));
        assert!(!PRESENCE_UNKNOWN.lock().unwrap().contains_key(bot));
    }

    #[test]
    fn code_spans_keep_angle_brackets_intact() {
        let html = simple_markdown(&html_escape("use `Vec<u8>` here"));
        assert_eq!(html, "use <code>Vec&lt;u8&gt;</code> here");
    }

    #[test]
    fn bold_strike_italic_and_headings() {
        assert_eq!(simple_markdown("**b** ~~s~~ *i*"), "<strong>b</strong> <del>s</del> <em>i</em>");
        assert_eq!(simple_markdown("# Title\nbody"), "<h1>Title</h1>\nbody");
    }

    #[test]
    fn mentions_match_whole_words_only() {
        let link = "<a>Al</a>";
        assert_eq!(replace_mention("hi @Al!", "@Al", link).as_deref(), Some("hi <a>Al</a>!"));
        assert_eq!(replace_mention("@Al", "@Al", link).as_deref(), Some("<a>Al</a>"));
        assert_eq!(replace_mention("hi @Alexander", "@Al", link), None);
        assert_eq!(replace_mention("me@Al.com", "@Al", link), None);
        assert!(replace_mention("ask @roommate", "@room", "").is_none());
        assert!(replace_mention("hey @room!", "@room", "").is_some());
        assert_eq!(
            replace_mention("@Alex and @Al", "@Al", link).as_deref(),
            Some("@Alex and <a>Al</a>"),
        );
    }

    #[test]
    fn italics_alone_are_formatted() {
        let f = format_message("this is *important*", &[]);
        assert_eq!(f.html.as_deref(), Some("this is <em>important</em>"));
        // Still nothing to format in a sum, so it stays plain text.
        assert!(format_message("5 * 3 * 2", &[]).html.is_none());
        assert!(may_have_markdown("*x*") && !may_have_markdown("just text"));
    }

    #[test]
    fn room_mentions_are_not_read_out_of_code() {
        let quoted = format_message("type `@room` to ping everyone", &[]);
        assert!(!quoted.room);
        assert_eq!(quoted.html.as_deref(), Some("type <code>@room</code> to ping everyone"));
        assert!(!format_message("```\nsend(\"@room\")\n```", &[]).room);
        let meant = format_message("hey @room, lunch?", &[]);
        assert!(meant.room && meant.html.is_none());
        assert!(!format_message("ask my @roommate", &[]).room);
    }

    #[test]
    fn a_member_without_a_name_is_not_mentioned_by_a_lone_at_sign() {
        let members = vec![
            (String::new(), "@ghost:example.org".to_string()),
            ("  ".to_string(), "@blank:example.org".to_string()),
            ("Al".to_string(), "@al:example.org".to_string()),
        ];
        let f = format_message("see you @ 5 with @Al @ - the usual place", &members);
        let mentioned: Vec<String> = f.user_ids.iter().map(|u| u.to_string()).collect();
        assert_eq!(mentioned, vec!["@al:example.org".to_string()]);
        assert_eq!(
            f.html.as_deref(),
            Some("see you @ 5 with <a href=\"https://matrix.to/#/%40al%3Aexample.org\">Al</a> @ - the usual place"),
        );
        // Nobody matched: the message stays plain text.
        let none = format_message("see you @ 5", &members);
        assert!(none.html.is_none() && none.user_ids.is_empty());
    }

    #[test]
    fn italics_ignore_arithmetic_and_unclosed() {
        assert_eq!(apply_italics("5 * 3 * 2"), "5 * 3 * 2");
        assert_eq!(apply_italics("a *b"), "a *b");
        assert_eq!(apply_italics("**"), "**");
    }

    #[test]
    fn headings_skip_code_blocks() {
        let html = simple_markdown("```\n# not a heading\n```");
        assert_eq!(html, "<pre><code># not a heading</code></pre>");
    }

    #[test]
    fn code_is_left_alone_by_the_other_passes() {
        // Two `**` in a block used to become <strong> around the middle.
        assert_eq!(
            simple_markdown("```\na ** b ** c\n```"),
            "<pre><code>a ** b ** c</code></pre>",
        );
        assert_eq!(
            simple_markdown("`*.rs` and `*.toml` are **both** fine"),
            "<code>*.rs</code> and <code>*.toml</code> are <strong>both</strong> fine",
        );
        // A one-word first line is the language, not code.
        assert_eq!(
            simple_markdown("```rust\nfn main() {}\n```"),
            "<pre><code class=\"language-rust\">fn main() {}</code></pre>",
        );
        assert_eq!(simple_markdown("```ls -la```"), "<pre><code>ls -la</code></pre>");
    }

    #[test]
    fn an_unclosed_fence_stays_as_typed() {
        // Nothing to format: the message goes out as plain text.
        assert!(format_message("```js\nconsole.log(1)", &[]).html.is_none());
        assert_eq!(simple_markdown("```"), "```");
        assert_eq!(simple_markdown("an empty `` pair"), "an empty `` pair");
        // Code around it still is code.
        assert_eq!(simple_markdown("```\nand `this` is code"), "```\nand <code>this</code> is code");
        assert_eq!(simple_markdown("`a``b`"), "<code>a</code><code>b</code>");
    }

    #[test]
    fn line_breaks_stay_real_inside_code_blocks() {
        let html = simple_markdown("see:\n```\none\ntwo\n```\nthen\nthis");
        assert_eq!(newlines_to_br(&html), "see:<pre><code>one\ntwo</code></pre>then<br>this");
    }
}

/// What an edit replaces. The SDK accepts a text replacement for any
/// `m.room.message`, so editing an image as `Text` turned the attachment
/// into a text message (its file name) for everyone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditKind {
    /// A text message.
    Text,
    /// A `/me` action: stays an emote.
    Emote,
    /// An image, video, file or audio message: the edit is its caption
    /// (empty removes it); the attachment stays.
    Caption,
}

/// Edit an existing message in a room. `markdown` as for `send_text`.
pub async fn edit_message(
    client: &matrix_sdk::Client,
    room_id: &str,
    event_id: &str,
    new_body: &str,
    kind: EditKind,
    markdown: bool,
) -> Result<(), AppError> {
    let room_id = parse_room_id(room_id)?;
    let room = client.get_room(&room_id).ok_or(AppError::RoomNotFound(room_id.to_string()))?;
    let event_id = matrix_sdk::ruma::EventId::parse(event_id).map_err(|_| AppError::Other("Invalid event ID".into()))?;
    // Same markdown / mention processing as a new message.
    let text_content = |built: RoomMessageEventContent| {
        if markdown {
            return built;
        }
        // Plain text as typed; keep the resolved intentional mentions.
        let mut plain = RoomMessageEventContent::text_plain(new_body);
        plain.mentions = built.mentions;
        plain
    };
    let edited = match kind {
        EditKind::Text => EditedContent::RoomMessage(text_content(build_message_content(&room, new_body).await).into()),
        EditKind::Emote => EditedContent::RoomMessage(build_emote_content(&room, new_body).await.into()),
        EditKind::Caption if new_body.trim().is_empty() => {
            EditedContent::MediaCaption { caption: None, formatted_caption: None, mentions: None }
        }
        EditKind::Caption => {
            let content = text_content(build_message_content(&room, new_body).await);
            let mentions = content.mentions.clone();
            let (caption, formatted_caption) = match content.msgtype {
                MessageType::Text(text) => (text.body, text.formatted),
                _ => (new_body.to_string(), None),
            };
            EditedContent::MediaCaption { caption: Some(caption), formatted_caption, mentions }
        }
    };
    let edit = room.make_edit_event(&event_id, edited).await.map_err(|e| AppError::Other(format!("Failed to edit: {e}")))?;
    room.send(edit).await?;
    Ok(())
}

/// Send or cancel a typing indicator in a room.
pub async fn send_typing(client: &matrix_sdk::Client, room_id: &str, typing: bool) -> Result<(), AppError> {
    let room_id = parse_room_id(room_id)?;
    let room = client.get_room(&room_id).ok_or(AppError::RoomNotFound(room_id.to_string()))?;
    room.typing_notice(typing).await?;
    Ok(())
}

/// Toggle a reaction emoji on a message.
pub async fn send_reaction(client: &matrix_sdk::Client, room_id: &str, event_id: &str, emoji: &str) -> Result<(), AppError> {
    let room_id = parse_room_id(room_id)?;
    let room = client.get_room(&room_id).ok_or(AppError::RoomNotFound(room_id.to_string()))?;
    let event_id = matrix_sdk::ruma::EventId::parse(event_id).map_err(|_| AppError::Other("Invalid event ID".into()))?;
    room.send(ReactionEventContent::from(Annotation::new(event_id, emoji.to_string()))).await?;
    Ok(())
}

/// Delete (redact) a message from a room.
pub async fn delete_message(client: &matrix_sdk::Client, room_id: &str, event_id: &str) -> Result<(), AppError> {
    let room_id = parse_room_id(room_id)?;
    let room = client.get_room(&room_id).ok_or(AppError::RoomNotFound(room_id.to_string()))?;
    let event_id = matrix_sdk::ruma::EventId::parse(event_id).map_err(|_| AppError::Other("Invalid event ID".into()))?;
    room.redact(&event_id, None, None).await.map_err(|e| AppError::Other(format!("Failed to delete: {e}")))?;
    Ok(())
}

/// Pin or unpin a message in a room.
pub async fn pin_message(client: &matrix_sdk::Client, room_id: &str, event_id: &str) -> Result<(), AppError> {
    let room_id = parse_room_id(room_id)?;
    let room = client.get_room(&room_id).ok_or(AppError::RoomNotFound(room_id.to_string()))?;
    let event_id = matrix_sdk::ruma::EventId::parse(event_id).map_err(|_| AppError::Other("Invalid event ID".into()))?;

    let mut pinned: Vec<matrix_sdk::ruma::OwnedEventId> = room.get_state_events_static::<RoomPinnedEventsEventContent>().await.ok()
        .and_then(|events| events.into_iter().next().and_then(|e| e.deserialize().ok().and_then(|ev| ev.as_sync().map(|s| match s {
            matrix_sdk::ruma::events::SyncStateEvent::Original(o) => o.content.pinned.clone(), _ => Vec::new(),
        })))).unwrap_or_default();

    if pinned.contains(&event_id) { pinned.retain(|id| id != &event_id); } else { pinned.push(event_id); }
    room.send_state_event(RoomPinnedEventsEventContent::new(pinned)).await.map_err(|e| AppError::Other(format!("Failed to pin: {e}")))?;
    Ok(())
}

/// Fetch pinned messages for a room.
pub async fn get_pinned_messages(client: &matrix_sdk::Client, room_id: &str) -> Result<Vec<MessageInfo>, AppError> {
    let room_id = parse_room_id(room_id)?;
    let room = client.get_room(&room_id).ok_or(AppError::RoomNotFound(room_id.to_string()))?;

    let pinned_ids: Vec<matrix_sdk::ruma::OwnedEventId> = room.get_state_events_static::<RoomPinnedEventsEventContent>().await.ok()
        .and_then(|events| events.into_iter().next().and_then(|e| e.deserialize().ok().and_then(|ev| ev.as_sync().map(|s| match s {
            matrix_sdk::ruma::events::SyncStateEvent::Original(o) => o.content.pinned.clone(), _ => Vec::new(),
        })))).unwrap_or_default();

    let mut messages = Vec::new();
    for eid in &pinned_ids {
        let event = match room.event(eid, None).await { Ok(e) => e, Err(_) => continue };
        if let Ok(AnySyncTimelineEvent::MessageLike(AnySyncMessageLikeEvent::RoomMessage(SyncMessageLikeEvent::Original(msg)))) = event.raw().deserialize() {
            let (body, formatted_body, image_mxc) = extract_message_content(&msg.content.msgtype);
            let member = room.get_member_no_sync(&msg.sender).await.ok().flatten();
            messages.push(MessageInfo {
                event_id: msg.event_id.to_string(), sender: msg.sender.to_string(),
                sender_name: member.as_ref().and_then(|m| m.display_name().map(|s| s.to_string())).unwrap_or_else(|| msg.sender.to_string()),
                body, formatted_body, transformed_body: None, image_mxc, reactions: Vec::new(),
                reply_to_id: None, reply_to_sender: None, reply_to_body: None,
                timestamp: msg.origin_server_ts.as_secs().into(),
                avatar_url: member.as_ref().and_then(|m| m.avatar_url()).map(|mxc| mxc.to_string()),
                ..Default::default()
            });
        }
    }
    Ok(messages)
}

/// Rooms with at most this many members get presence fetched per member
/// (sliding sync delivers no presence, so the store has none).
const PRESENCE_FETCH_LIMIT: usize = 50;
/// Concurrent presence requests when filling a member list.
const PRESENCE_FETCH_CONCURRENCY: usize = 8;
/// Per-request timeout for presence lookups.
const PRESENCE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

fn presence_label(state: &matrix_sdk::ruma::presence::PresenceState) -> &'static str {
    match state {
        matrix_sdk::ruma::presence::PresenceState::Online => "online",
        matrix_sdk::ruma::presence::PresenceState::Unavailable => "idle",
        _ => "offline",
    }
}

/// How long a user the server has no presence for isn't asked about again
/// by member-list refreshes.
const PRESENCE_UNKNOWN_FOR: std::time::Duration = std::time::Duration::from_secs(15 * 60);

/// Users the server said it has no presence for, and when. The member list
/// is refreshed every half minute while it's open, and each refresh asked
/// again about every one of them (a 404 each, for bots and bridged users
/// that never set any).
static PRESENCE_UNKNOWN: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>> =
    std::sync::LazyLock::new(Default::default);

/// Whether the server recently said it has no presence for this user.
fn presence_unknown(user_id: &str, now: std::time::Instant) -> bool {
    let mut unknown = PRESENCE_UNKNOWN.lock().unwrap_or_else(|e| e.into_inner());
    unknown.retain(|_, at| now.duration_since(*at) < PRESENCE_UNKNOWN_FOR);
    unknown.contains_key(user_id)
}

fn note_presence_unknown(user_id: &str, now: std::time::Instant) {
    PRESENCE_UNKNOWN.lock().unwrap_or_else(|e| e.into_inner()).insert(user_id.to_string(), now);
}

/// Ask the user's homeserver for their current presence. Fails if the
/// server has presence disabled or hides it from us.
pub async fn fetch_presence(client: &matrix_sdk::Client, user_id: &str) -> Result<crate::models::Presence, AppError> {
    use matrix_sdk::ruma::api::client::presence::get_presence;
    let uid = crate::rooms::parse_user_id(user_id)?;
    let resp = tokio::time::timeout(PRESENCE_TIMEOUT, client.send(get_presence::v3::Request::new(uid)))
        .await
        .map_err(|_| AppError::Other("Presence request timed out".into()))?
        .map_err(|e| {
            // "Not found" is an answer (this user has no presence), unlike a
            // request that failed: remembered, so refreshes stop asking.
            if e.as_client_api_error().is_some_and(|api| api.status_code.as_u16() == 404) {
                note_presence_unknown(user_id, std::time::Instant::now());
            }
            AppError::Other(format!("Presence unavailable: {e}"))
        })?;
    PRESENCE_UNKNOWN.lock().unwrap_or_else(|e| e.into_inner()).remove(user_id);
    Ok(crate::models::Presence {
        state: presence_label(&resp.presence).to_string(),
        status_msg: resp.status_msg.filter(|s| !s.is_empty()),
        last_active_secs: resp.last_active_ago.map(|d| d.as_secs()),
        currently_active: resp.currently_active.unwrap_or(false),
    })
}

/// Recent messages that highlighted us (mentions / keywords), across all
/// rooms, newest first — the server's `/notifications?only=highlight`.
/// Encrypted ones are decrypted locally where we have the keys. (The server
/// can't evaluate mentions inside encrypted messages; the app adds those
/// from live notifications and loaded timelines.)
pub async fn fetch_highlights(client: &matrix_sdk::Client, limit: u32) -> Result<Vec<crate::models::MentionItem>, AppError> {
    use matrix_sdk::ruma::api::client::push::get_notifications;
    use matrix_sdk::ruma::events::room::encrypted::OriginalSyncRoomEncryptedEvent;
    let mut request = get_notifications::v3::Request::new();
    request.limit = Some(matrix_sdk::ruma::UInt::from(limit));
    request.only = Some("highlight".into());
    let response = client.send(request).await
        .map_err(|e| AppError::Other(format!("Couldn't load mentions: {e}")))?;

    let mut out = Vec::new();
    for n in response.notifications {
        let Some(room) = client.get_room(&n.room_id) else { continue };
        let Ok(mut json) = n.event.deserialize_as::<serde_json::Value>() else { continue };
        if json["type"] == "m.room.encrypted" {
            let raw = matrix_sdk::ruma::serde::Raw::<OriginalSyncRoomEncryptedEvent>::from_json(n.event.json().to_owned());
            match room.decrypt_event(&raw, None).await {
                Ok(ev) => match ev.raw().deserialize_as::<serde_json::Value>() {
                    Ok(j) => json = j,
                    Err(_) => continue,
                },
                Err(_) => continue, // no key: nothing to show
            }
        }
        if json["type"] != "m.room.message" {
            continue;
        }
        let body = json["content"]["body"].as_str().unwrap_or_default();
        if body.trim().is_empty() {
            continue;
        }
        let sender = json["sender"].as_str().unwrap_or_default().to_string();
        let sender_name = match matrix_sdk::ruma::UserId::parse(&sender) {
            Ok(uid) => room.get_member_no_sync(&uid).await.ok().flatten()
                .and_then(|m| m.display_name().map(str::to_string))
                .unwrap_or_else(|| uid.localpart().to_string()),
            Err(_) => sender.clone(),
        };
        out.push(crate::models::MentionItem {
            room_id: n.room_id.to_string(),
            event_id: json["event_id"].as_str().unwrap_or_default().to_string(),
            sender,
            sender_name,
            body: body.lines().next().unwrap_or("").chars().take(200).collect(),
            timestamp: json["origin_server_ts"].as_u64().map(|ms| ms / 1000)
                .unwrap_or_else(|| u64::from(n.ts.as_secs())),
        });
    }
    Ok(out)
}

/// Longest text kept for hover previews.
const PREVIEW_TEXT_LIMIT: usize = 600;

/// A room's threads, most recently active first (server `/threads`, with
/// each root's bundled thread summary).
pub async fn recent_threads(client: &matrix_sdk::Client, room_id: &str, limit: u32) -> Result<Vec<crate::models::ThreadPreview>, AppError> {
    use matrix_sdk::room::ListThreadsOptions;
    let rid = parse_room_id(room_id)?;
    let room = client.get_room(&rid).ok_or_else(|| AppError::RoomNotFound(room_id.into()))?;
    let opts = ListThreadsOptions {
        limit: Some(matrix_sdk::ruma::UInt::from(limit)),
        ..Default::default()
    };
    let roots = room.list_threads(opts).await.map_err(|e| AppError::Other(format!("Couldn't load threads: {e}")))?;
    let name_of = |uid: &str| {
        let room = room.clone();
        let uid = uid.to_string();
        async move {
            let Ok(user) = matrix_sdk::ruma::UserId::parse(&uid) else { return uid };
            room.get_member_no_sync(&user).await.ok().flatten()
                .and_then(|m| m.display_name().map(str::to_string))
                .unwrap_or_else(|| user.localpart().to_string())
        }
    };
    let mut out = Vec::new();
    for ev in roots.chunk {
        let Ok(json) = ev.raw().deserialize_as::<serde_json::Value>() else { continue };
        let Some(root_id) = json["event_id"].as_str() else { continue };
        let sender = json["sender"].as_str().unwrap_or_default().to_string();
        let full = json["content"]["body"].as_str().unwrap_or("").trim().to_string();
        let body = full.lines().next().map(|l| l.chars().take(120).collect::<String>())
            .filter(|b| !b.trim().is_empty())
            .unwrap_or_else(|| "(message)".into());
        let thread = &json["unsigned"]["m.relations"]["m.thread"];
        let latest = &thread["latest_event"];
        let ts = |v: &serde_json::Value| v["origin_server_ts"].as_u64().map(|ms| ms / 1000);
        let latest_sender = latest["sender"].as_str().map(str::to_string);
        out.push(crate::models::ThreadPreview {
            root_id: root_id.to_string(),
            sender_name: name_of(&sender).await,
            sender,
            body,
            reply_count: thread["count"].as_u64().unwrap_or(0) as u32,
            last_activity: ts(latest).or_else(|| ts(&json)).unwrap_or(0),
            latest_sender: latest_sender.clone(),
            latest_sender_name: match latest_sender {
                Some(s) => Some(name_of(&s).await),
                None => None,
            },
            full_body: full.chars().take(PREVIEW_TEXT_LIMIT).collect(),
            latest_body: latest["content"]["body"].as_str()
                .map(|b| b.trim().chars().take(PREVIEW_TEXT_LIMIT).collect::<String>())
                .filter(|b| !b.is_empty()),
        });
    }
    // The server orders by latest activity; keep that, newest first.
    out.sort_by_key(|a| std::cmp::Reverse(a.last_activity));
    Ok(out)
}

/// Set our own presence (online, or offline to stop sharing activity).
///
/// Through `Client::set_presence`, which also makes it the presence every
/// sync request carries (SDK 0.19: generated sync requests send the
/// client's presence, online unless told otherwise) — a bare presence
/// request was overridden by the next sync.
pub async fn set_own_presence(client: &matrix_sdk::Client, online: bool) -> Result<(), AppError> {
    use matrix_sdk::ruma::presence::PresenceState;
    let state = if online { PresenceState::Online } else { PresenceState::Offline };
    client.set_presence(state, None, true).await
        .map_err(|e| AppError::Other(format!("Couldn't set presence: {e}")))?;
    Ok(())
}

/// Set our status message (`/status`, `/away`): shown with our presence in
/// other clients' member lists and profile cards. `None` clears it.
pub async fn set_status(
    client: &matrix_sdk::Client,
    state: matrix_sdk::ruma::presence::PresenceState,
    status: Option<&str>,
) -> Result<(), AppError> {
    // Also the presence sync requests carry from now on (see `set_own_presence`).
    client.set_presence(state, status.map(str::to_owned), true).await
        .map_err(|e| AppError::Other(format!("Couldn't set status: {e}")))?;
    Ok(())
}

/// Fetch the member list for a room with presence and power level info.
pub async fn get_room_members(client: &matrix_sdk::Client, room_id: &str) -> Result<Vec<MemberInfo>, AppError> {
    let room_id = parse_room_id(room_id)?;
    let room = client.get_room(&room_id).ok_or(AppError::RoomNotFound(room_id.to_string()))?;
    let members = room.members(RoomMemberships::JOIN).await?;
    let store = client.state_store();

    let mut result = Vec::new();
    for m in &members {
        let power_level = match m.power_level() {
            matrix_sdk::ruma::events::room::power_levels::UserPowerLevel::Infinite => 100,
            matrix_sdk::ruma::events::room::power_levels::UserPowerLevel::Int(n) => i64::from(n),
            _ => 0,
        };
        let role = if power_level >= 100 { "Admin" } else if power_level >= 50 { "Moderator" } else { "Member" }.to_string();
        let (presence, status_msg) = match store.get_presence_event(m.user_id()).await {
            Ok(Some(raw)) => raw.deserialize().ok()
                .map(|ev| (presence_label(&ev.content.presence).to_string(), ev.content.status_msg.clone()))
                .unwrap_or(("offline".to_string(), None)),
            _ => ("offline".to_string(), None),
        };
        result.push(MemberInfo {
            user_id: m.user_id().to_string(),
            display_name: m.display_name().map(|s| s.to_string()).unwrap_or_else(|| m.user_id().to_string()),
            avatar_url: m.avatar_url().map(|mxc| mxc.to_string()),
            power_level, role, presence, status_msg,
            server_name: m.user_id().server_name().to_string(),
            last_active_secs: None,
        });
    }
    // Sliding sync carries no presence, so the store is usually empty: ask
    // the servers directly for small rooms.
    if result.len() <= PRESENCE_FETCH_LIMIT {
        use futures_util::StreamExt;
        // (The profile card still asks for anyone, each time it opens.)
        let now = std::time::Instant::now();
        let ids: Vec<(usize, String)> = result.iter().map(|m| m.user_id.clone()).enumerate()
            .filter(|(_, uid)| !presence_unknown(uid, now))
            .collect();
        let fetched: Vec<Option<(usize, crate::models::Presence)>> = futures_util::stream::iter(ids)
            .map(|(i, uid)| {
                let client = client.clone();
                async move { fetch_presence(&client, &uid).await.ok().map(|p| (i, p)) }
            })
            .buffer_unordered(PRESENCE_FETCH_CONCURRENCY)
            .collect()
            .await;
        let fetched = fetched.into_iter().flatten();
        for (i, p) in fetched {
            let m = &mut result[i];
            m.presence = p.state;
            m.last_active_secs = p.last_active_secs;
            if p.status_msg.is_some() {
                m.status_msg = p.status_msg;
            }
        }
    }
    result.sort_by(|a, b| b.power_level.cmp(&a.power_level).then_with(|| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase())));
    Ok(result)
}

/// Send a read receipt and fully-read marker for a message.
pub async fn send_read_receipt(client: &matrix_sdk::Client, room_id: &str, event_id: &str) -> Result<(), AppError> {
    let room_id = parse_room_id(room_id)?;
    let room = client.get_room(&room_id).ok_or(AppError::RoomNotFound(room_id.to_string()))?;
    let event_id = matrix_sdk::ruma::EventId::parse(event_id).map_err(|_| AppError::Other("Invalid event ID".into()))?;
    let receipts = matrix_sdk::room::Receipts::new().fully_read_marker(Some(event_id.clone())).public_read_receipt(Some(event_id));
    room.send_multiple_receipts(receipts).await.map_err(|e| AppError::Other(format!("Failed to send receipt: {e}")))?;
    Ok(())
}

/// Forward a message to another room by sending its content there.
pub async fn forward_message(client: &matrix_sdk::Client, target_room_id: &str, body: &str, formatted_body: Option<&str>) -> Result<(), AppError> {
    let target_id = matrix_sdk::ruma::RoomId::parse(target_room_id)
        .map_err(|_| AppError::Other("Invalid target room ID".into()))?;
    let room = client.get_room(&target_id)
        .ok_or(AppError::RoomNotFound(target_id.to_string()))?;

    let content = if let Some(html) = formatted_body {
        RoomMessageEventContent::text_html(body, html)
    } else {
        RoomMessageEventContent::text_plain(body)
    };
    room.send(content).await.map_err(|e| AppError::Other(format!("Failed to forward: {e}")))?;
    Ok(())
}

/// Server-side message search result.
#[derive(Clone, Debug)]
pub struct SearchResult {
    pub event_id: String,
    pub sender: String,
    pub sender_name: String,
    pub body: String,
    pub timestamp: u64,
    pub room_id: String,
}

/// Search messages server-side via the Matrix search API.
pub async fn search_messages(
    client: &matrix_sdk::Client,
    room_id: &str,
    query: &str,
    next_batch: Option<&str>,
) -> Result<(Vec<SearchResult>, Option<String>), AppError> {
    use matrix_sdk::ruma::api::client::search::search_events;

    let rid = matrix_sdk::ruma::RoomId::parse(room_id)
        .map_err(|_| AppError::Other("Invalid room ID".into()))?;

    let mut criteria = search_events::v3::Criteria::new(query.to_string());

    // Filter to this room only
    let mut filter = matrix_sdk::ruma::api::client::filter::RoomEventFilter::default();
    filter.rooms = Some(vec![rid.to_owned()]);
    criteria.filter = filter;
    criteria.order_by = Some(search_events::v3::OrderBy::Recent);

    let mut categories = search_events::v3::Categories::new();
    categories.room_events = Some(criteria);

    let mut request = search_events::v3::Request::new(categories);
    request.next_batch = next_batch.map(|s| s.to_string());

    let response = client.send(request).await
        .map_err(|e| AppError::Other(format!("Search failed: {e}")))?;

    let mut results = Vec::new();
    let room_events = &response.search_categories.room_events;
    {
        for item in &room_events.results {
            if let Some(ref raw_event) = item.result {
                // Parse from raw JSON to extract fields
                let json = raw_event.json();
                let val: serde_json::Value = match serde_json::from_str(json.get()) {
                    Ok(v) => v,
                    Err(_) => continue,
                };
                let event_id = val["event_id"].as_str().unwrap_or_default().to_string();
                let sender = val["sender"].as_str().unwrap_or_default().to_string();
                let sender_name = sender.split(':').next().unwrap_or(&sender)
                    .trim_start_matches('@').to_string();
                let body = val["content"]["body"].as_str().unwrap_or_default().to_string();
                let timestamp = val["origin_server_ts"].as_u64().unwrap_or(0) / 1000;
                if !event_id.is_empty() && !body.is_empty() {
                    results.push(SearchResult {
                        event_id,
                        sender,
                        sender_name,
                        body,
                        timestamp,
                        room_id: room_id.to_string(),
                    });
                }
            }
        }
    }

    Ok((results, room_events.next_batch.clone()))
}

/// Fetch an event's raw JSON (pretty-printed) for "View source".
pub async fn get_event_source(client: &matrix_sdk::Client, room_id: &str, event_id: &str) -> Result<String, AppError> {
    let room_id = parse_room_id(room_id)?;
    let room = client.get_room(&room_id).ok_or(AppError::RoomNotFound(room_id.to_string()))?;
    let event_id = matrix_sdk::ruma::EventId::parse(event_id).map_err(|_| AppError::Other("Invalid event ID".into()))?;
    let event = room.event(&event_id, None).await.map_err(|e| AppError::Other(format!("Failed to fetch event: {e}")))?;
    let value: serde_json::Value = serde_json::from_str(event.raw().json().get())
        .map_err(|e| AppError::Other(format!("Invalid event JSON: {e}")))?;
    serde_json::to_string_pretty(&value).map_err(|e| AppError::Other(e.to_string()))
}
