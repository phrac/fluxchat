package org.fluxchat.companion.agents

/**
 * Reading runs out of a room's messages: a port of the desktop's agents.rs
 * (`request_state`, `prompt_choices`, `pending_question`, `progress_steps`,
 * `protocol_runs`, `agent_updates`). The phone keeps one timeline per agent
 * room with thread replies in it, so a thread's view is its root plus the
 * replies that name it.
 */
object Runs {
    /** Prompts older than this aren't live any more. */
    const val PROMPT_MAX_AGE_MS = 60L * 60 * 1000
    private const val STEP_MAX_CHARS = 300

    /** The state an agent's reactions give a request (one of your messages). */
    fun requestState(h: Harness, msg: Msg, agent: String): RunState? {
        fun byAgent(emoji: String) = emoji.isNotEmpty() &&
            msg.reactions.any { sameEmoji(it.emoji, emoji) && agent in it.users }
        // Done / failed win: the working one is taken back a few seconds later.
        return when {
            byAgent(h.failedReaction) -> RunState.Failed
            byAgent(h.doneReaction) -> RunState.Done
            byAgent(h.workingReaction) -> RunState.Working
            else -> null
        }
    }

    /**
     * Whether the agent posted after `msgs[i]` (step lines aside: Hermes's
     * heartbeat runs on a timer): a prompt of its is over then.
     */
    fun movedOn(msgs: List<Msg>, i: Int, agent: String): Boolean =
        msgs.drop(i + 1).any { it.sender == agent && !it.isLocal && it.isMessage && progressSteps(it.body) == null }

    fun markedOver(msg: Msg, h: Harness): Boolean {
        val body = msg.body.trimStart()
        return h.promptOverMarkers.any { it.isNotEmpty() && body.startsWith(it) }
    }

    /**
     * A question asked as text (Hermes's clarify: "❓ …", then "  1. choice")
     * still waiting in this view: its numbered choices (empty: answer in your
     * own words). Null = not one, or answered / superseded.
     */
    fun pendingQuestion(msgs: List<Msg>, i: Int, agent: String, h: Harness, now: Long): List<Pair<String, String>>? {
        val msg = msgs.getOrNull(i) ?: return null
        val prefix = h.questionPrefix
        if (prefix.isEmpty() || msg.sender != agent || !msg.body.trimStart().startsWith(prefix) || now - msg.ts > PROMPT_MAX_AGE_MS) {
            return null
        }
        if (msgs.drop(i + 1).any { !it.isLocal && it.isMessage && (it.sender != agent || progressSteps(it.body) == null) }) {
            return null
        }
        return msg.body.lines().mapNotNull { l ->
            val t = l.trim()
            val dot = t.indexOf(". ")
            if (dot <= 0) return@mapNotNull null
            val n = t.substring(0, dot)
            val rest = t.substring(dot + 2).trim()
            if (n.all { it.isDigit() } && rest.isNotEmpty()) n to rest else null
        }
    }

    /** A reaction prompt's choices: the emoji its sender reacted with, labelled. */
    fun promptChoices(msg: Msg, now: Long, labels: List<Choice>): List<Pair<String, String>> {
        if (now - msg.ts > PROMPT_MAX_AGE_MS) return emptyList()
        // In the harness's order (Approve first), not the order reactions came in.
        val rank = { e: String -> labels.indexOfFirst { sameEmoji(it.emoji, e) }.let { if (it < 0) labels.size else it } }
        return msg.reactions.filter { msg.sender in it.users }
            .sortedBy { rank(it.emoji) }
            .map { it.emoji to choiceLabel(it.emoji, msg.body, labels) }
    }

    private fun bare(e: String) = e.trimEnd('️')
    private fun sameEmoji(a: String, b: String) = bare(a) == bare(b)

    /**
     * A prompt's Deny choice, if it has one (an approval's emoji, or its
     * label): the notification's quick reply denies with a reason with it.
     */
    fun denyChoice(choices: List<Pair<String, String>>): String? =
        choices.firstOrNull { (k, label) ->
            bare(k) == "❌" || bare(k) == "❎" || label.contains("deny", ignoreCase = true)
        }?.first

    fun choiceLabel(emoji: String, body: String, labels: List<Choice>): String {
        labels.firstOrNull { sameEmoji(it.emoji, emoji) }?.let { return it.label }
        when (bare(emoji)) {
            "✅" -> return "Approve once"
            "🌀" -> return "For this session"
            "♾" -> return "Always"
            "❌", "❎" -> return "Deny"
        }
        return body.lines().firstNotNullOfOrNull { l ->
            val t = l.trim()
            if (t.startsWith(emoji)) t.removePrefix(emoji).trim().replace("`", "").takeIf { it.isNotEmpty() } else null
        } ?: emoji
    }

    /**
     * An approval you've answered: "✅ Approve once" from a person's reaction
     * with one of the harness's approval emoji on an agent message asking for
     * approval (null while it's open, or for other messages — a ✅ on an
     * ordinary answer is just a reaction).
     */
    fun answeredApproval(msg: Msg, h: Harness, agents: Collection<String>): String? {
        if (h.approvals.isEmpty() || !msg.body.contains("approv", ignoreCase = true)) return null
        val r = msg.reactions.firstOrNull { r -> h.approvals.any { sameEmoji(it.emoji, r.emoji) } && r.users.any { it !in agents } } ?: return null
        return "${r.emoji} ${choiceLabel(r.emoji, msg.body, h.approvals)}"
    }

    /**
     * A run's step as a status line shows it: a heartbeat ("⏳ Working — 3 min
     * — iteration 17/150, execute_code") cut to what's new in it, since the
     * line already says Working and for how long.
     */
    fun stepLabel(step: String?): String? {
        val s = step?.replace("`", "") ?: return null
        return if (isHeartbeat(s)) s.substringAfterLast(" — ").takeIf { it.isNotBlank() && it != s } ?: s else s
    }

    /** Hermes's timer heartbeat ("⏳ Working — 3 min — iteration 15/150, terminal"): a status line, not tool work. */
    fun isHeartbeat(body: String): Boolean = body.trim().let { b -> b.startsWith("⏳") && '\n' !in b }

    /** One line of a progress message: a tool emoji, a space, what it's doing. */
    fun isStep(line: String): Boolean {
        val sp = line.indexOf(' ')
        if (sp <= 0) return false
        val head = line.substring(0, sp)
        return line.substring(sp + 1).isNotBlank() && line.codePointCount(0, line.length) <= STEP_MAX_CHARS && isEmoji(head)
    }

    /**
     * The steps of a progress message: every line a step. A terminal command
     * is a fenced block instead (`💻 terminal` then the command in a fence, or
     * just the fence for back-to-back commands): one step, `💻 {command}`,
     * replacing the header before it. Same as the desktop's `progress_steps`.
     */
    fun progressSteps(body: String): List<String>? {
        val lines = body.lines().map { it.trim() }.filter { it.isNotEmpty() }
        val steps = ArrayList<String>()
        var emoji = "💻"
        // A step line seen: code with none anywhere is an answer, not a log.
        var named = false
        var i = 0
        while (i < lines.size) {
            val line = lines[i]
            if (line.startsWith("```")) {
                val end = (i + 1 until lines.size).firstOrNull { lines[it].startsWith("```") } ?: return null
                // A log that goes on from the bubble before it opens with the
                // commands (the header stayed behind): before any step line
                // only a command as the gateway writes it, one line.
                if (!named && end != i + 2) return null
                val cmd = lines.subList(i + 1, end).joinToString(" ")
                if (cmd.isEmpty()) return null
                // `💻 terminal` right before the block: the block says what it ran.
                val last = steps.lastOrNull()
                if (last != null && i > 0 && last == lines[i - 1] && ' ' !in last.substringAfter(' ').trim()) {
                    steps.removeAt(steps.size - 1)
                    emoji = last.substringBefore(' ')
                }
                steps += "$emoji $cmd"
                i = end + 1
            } else if (isStep(line)) {
                steps += line
                named = true
                i++
            } else if (steps.isNotEmpty() && isRepeatMark(line)) {
                steps[steps.size - 1] = steps.last() + " " + line
                i++
            } else {
                return null
            }
        }
        return steps.takeIf { named && it.isNotEmpty() }
    }

    /** `(×2)`: the line the gateway puts after a command it ran again. */
    private fun isRepeatMark(line: String): Boolean =
        line.startsWith("(×") && line.endsWith(")") && line.length > 3 && line.substring(2, line.length - 1).all { it in '0'..'9' }

    /** Whether `s` is one emoji (incl. ZWJ sequences, skin tones, keycaps, flags). */
    fun isEmoji(s: String): Boolean {
        if (s.isEmpty()) return false
        var sawPictograph = false
        var i = 0
        while (i < s.length) {
            val cp = s.codePointAt(i)
            i += Character.charCount(cp)
            when {
                cp == 0xFE0F || cp == 0x200D || cp == 0x20E3 || cp in 0x1F3FB..0x1F3FF || cp in 0xE0020..0xE007F -> {}
                cp in 0x1F1E6..0x1F1FF -> sawPictograph = true // regional indicators (flags)
                cp >= 0x1F000 -> sawPictograph = true
                isBmpEmoji(cp) -> sawPictograph = true
                cp in '0'.code..'9'.code || cp == '#'.code || cp == '*'.code -> if (!s.contains('⃣')) return false
                else -> return false
            }
        }
        return sawPictograph || s.contains('⃣')
    }

    /**
     * The emoji below U+1F000 (Unicode `Emoji=Yes`), as inclusive ranges. The
     * whole U+2190–2BFF block used to count, which made box drawing, maths
     * and plain marks "emoji": an agent's file tree (`├── src`) or a
     * `✓ done` list read as a step log — folded away, and no longer ending an
     * open prompt. The desktop asks the `emojis` crate, which is this list.
     */
    private val BMP_EMOJI = intArrayOf(
        0x00A9, 0x00A9, 0x00AE, 0x00AE, 0x203C, 0x203C, 0x2049, 0x2049, 0x2122, 0x2122, 0x2139, 0x2139,
        0x2194, 0x2199, 0x21A9, 0x21AA, 0x231A, 0x231B, 0x2328, 0x2328, 0x23CF, 0x23CF, 0x23E9, 0x23F3,
        0x23F8, 0x23FA, 0x24C2, 0x24C2, 0x25AA, 0x25AB, 0x25B6, 0x25B6, 0x25C0, 0x25C0, 0x25FB, 0x25FE,
        0x2600, 0x2604, 0x260E, 0x260E, 0x2611, 0x2611, 0x2614, 0x2615, 0x2618, 0x2618, 0x261D, 0x261D,
        0x2620, 0x2620, 0x2622, 0x2623, 0x2626, 0x2626, 0x262A, 0x262A, 0x262E, 0x262F, 0x2638, 0x263A,
        0x2640, 0x2640, 0x2642, 0x2642, 0x2648, 0x2653, 0x265F, 0x2660, 0x2663, 0x2663, 0x2665, 0x2666,
        0x2668, 0x2668, 0x267B, 0x267B, 0x267E, 0x267F, 0x2692, 0x2697, 0x2699, 0x2699, 0x269B, 0x269C,
        0x26A0, 0x26A1, 0x26A7, 0x26A7, 0x26AA, 0x26AB, 0x26B0, 0x26B1, 0x26BD, 0x26BE, 0x26C4, 0x26C5,
        0x26C8, 0x26C8, 0x26CE, 0x26CF, 0x26D1, 0x26D1, 0x26D3, 0x26D4, 0x26E9, 0x26EA, 0x26F0, 0x26F5,
        0x26F7, 0x26FA, 0x26FD, 0x26FD, 0x2702, 0x2702, 0x2705, 0x2705, 0x2708, 0x270D, 0x270F, 0x270F,
        0x2712, 0x2712, 0x2714, 0x2714, 0x2716, 0x2716, 0x271D, 0x271D, 0x2721, 0x2721, 0x2728, 0x2728,
        0x2733, 0x2734, 0x2744, 0x2744, 0x2747, 0x2747, 0x274C, 0x274C, 0x274E, 0x274E, 0x2753, 0x2755,
        0x2757, 0x2757, 0x2763, 0x2764, 0x2795, 0x2797, 0x27A1, 0x27A1, 0x27B0, 0x27B0, 0x27BF, 0x27BF,
        0x2934, 0x2935, 0x2B05, 0x2B07, 0x2B1B, 0x2B1C, 0x2B50, 0x2B50, 0x2B55, 0x2B55, 0x3030, 0x3030,
        0x303D, 0x303D, 0x3297, 0x3297, 0x3299, 0x3299,
    )

    private fun isBmpEmoji(cp: Int): Boolean {
        var i = 0
        while (i < BMP_EMOJI.size) {
            if (cp < BMP_EMOJI[i]) return false
            if (cp <= BMP_EMOJI[i + 1]) return true
            i += 2
        }
        return false
    }

    /**
     * A view's messages: the room's own (no thread replies), or a thread's
     * root and replies.
     */
    fun viewMessages(all: List<Msg>, key: ViewKey): List<Msg> = when (val root = key.threadRoot) {
        null -> all.filter { it.threadRoot == null }
        else -> all.filter { it.id == root || it.threadRoot == root }
    }

    /** Own-message ↔ run-start match tolerance (echo vs server timestamps). */
    const val REQUEST_MATCH_SLACK_MS = 2_000L

    /**
     * The request behind the run that began at [since] in a view: your
     * message sent then, else — a prompt with no request to hang on, a run
     * dated from a status message — the thread's root. Not always the root:
     * a session is one thread, so `!usage` asked in it was held against the
     * session's first request, which is a task, and was recorded as a run
     * of its own (lone commands aren't tasks, [History.isLoneCommand]).
     * With slack: a local echo (`~txn`) gets re-timestamped with the
     * server's origin_server_ts when the real event lands.
     */
    fun requestOf(all: List<Msg>, key: ViewKey, since: Long): Msg? =
        viewMessages(all, key).asReversed()
            .filter { it.isOwn && kotlin.math.abs(it.ts - since) <= REQUEST_MATCH_SLACK_MS }
            .minByOrNull { kotlin.math.abs(it.ts - since) }
            ?: key.threadRoot?.let { root -> all.firstOrNull { it.id == root } }

    /** Thread roots with replies loaded among `all`. */
    private fun loadedThreads(all: List<Msg>): Set<String> = all.mapNotNullTo(HashSet()) { it.threadRoot }

    /** The choices of a prompt `msgs[i]` that's still open in this view (protocol, reactions). */
    fun openPrompt(msgs: List<Msg>, i: Int, h: Harness, now: Long): List<Pair<String, String>> {
        val msg = msgs[i]
        msg.agent?.takeIf { it.choices.isNotEmpty() }?.let { p ->
            return if (p.runState() == RunState.NeedsYou) p.choices.map { it.key to it.label } else emptyList()
        }
        if (movedOn(msgs, i, msg.sender) || markedOver(msg, h)) return emptyList()
        return promptChoices(msg, now, h.approvals)
    }

    /**
     * Whether `agent` answers in threads here: as its last finished request
     * went, else its habit. [loaded]: thread roots with replies loaded — the
     * SDK's thread summary can trail the replies themselves (agents.rs
     * `has_thread`), and going by the summary alone put the next run on the
     * room, then moved it to its thread: two records for one request.
     */
    fun repliesInThreads(roomMsgs: List<Msg>, agent: String, h: Harness, isDm: Boolean, loaded: Set<String> = emptySet()): Boolean =
        roomMsgs.asReversed().firstOrNull { it.isOwn && it.threadRoot == null && requestState(h, it, agent) == RunState.Done }
            ?.let { it.hasThread || it.id in loaded } ?: (h.replyInThread && !isDm)

    /**
     * Whether [body] is the harness's stop command and nothing else (`!stop`;
     * with the agent's mention in front for harnesses that take it that way)
     * — agents.rs `is_stop_command`.
     */
    fun isStopCommand(body: String, h: Harness): Boolean {
        if (h.stop.isEmpty()) return false
        val stop = h.command(h.stop)
        val words = body.split(' ', '\n', '\t', '\r').filter { it.isNotEmpty() }
        return when (words.size) {
            1 -> words[0].equals(stop, ignoreCase = true)
            2 -> h.mentionCommands && words[0].startsWith("@") && words[1].equals(stop, ignoreCase = true)
            else -> false
        }
    }

    /**
     * When you stopped the run that began at [since], going by one session's
     * messages in order ([viewMessages]): your stop command after it, once
     * the agent has answered — a status reaction on it, or anything it posted
     * afterwards ("⚡ Stopped. You can continue this session.", which reads
     * as a step line, so those count). Nothing else says such a run is over:
     * Hermes leaves its 👀 on a request it was told to stop, and a working
     * status bubble as it was, so the run showed as working until it counted
     * as stalled two hours later (agents.rs `stopped_at`).
     */
    fun stoppedAt(msgs: List<Msg>, agent: String, h: Harness, since: Long): Long? {
        var asked: Long? = null
        for (m in msgs) {
            if (!m.isMessage) continue
            if (m.isOwn && m.ts > since && isStopCommand(m.body, h)) {
                if (requestState(h, m, agent) != null) return m.ts
                if (asked == null) asked = m.ts
            } else if (asked != null && m.sender == agent && !m.isLocal) {
                return asked
            }
        }
        return null
    }

    /**
     * [runs]: per view, its run. From [agentUpdates] a run you stopped is
     * still in there, marked ([RunInfo.stopped]), so agents' reports merge
     * by rank; [roomRuns] takes those out — null in [runs], listed in
     * [stopped] for the history.
     */
    data class Result(val runs: Map<ViewKey, RunInfo?>, val prompts: List<String>, val stopped: Map<ViewKey, RunInfo> = emptyMap())

    /**
     * What `agent`'s signals say about the runs in a room (all its loaded
     * messages). [tracked]: thread keys already shown as live runs — a
     * request that stops counting as threaded (it ended with no reply in its
     * thread) still reports on its key, so that run gets its end.
     */
    fun agentUpdates(
        roomId: String,
        all: List<Msg>,
        agent: String,
        h: Harness,
        isDm: Boolean,
        now: Long,
        tracked: Set<ViewKey> = emptySet(),
    ): Result {
        val updates = LinkedHashMap<ViewKey, RunInfo?>()
        val prompts = ArrayList<String>()
        val views = HashMap<ViewKey, List<Msg>>()
        fun view(k: ViewKey) = views.getOrPut(k) { viewMessages(all, k) }
        val roomMsgs = view(ViewKey(roomId))
        val loaded = loadedThreads(all)

        // A finished run's end, as far as its view can date it: the agent's
        // last word there since the request. Reactions carry no time, and the
        // ✅ lands right behind the answer; "ended when the request was sent"
        // made a long run old news the moment it finished.
        fun dated(msgs: List<Msg>, r: RunInfo): RunInfo =
            if (r.state.live) r else r.copy(ended = listOfNotNull(r.ended, lastWord(msgs, agent, r.since)).maxOrNull())

        fun viewPrompts(msgs: List<Msg>): List<Msg> = msgs.indices.filter { i ->
            val m = msgs[i]
            m.sender == agent && (openPrompt(msgs, i, h, now).isNotEmpty() || pendingQuestion(msgs, i, agent, h, now) != null)
        }.map { msgs[it] }

        fun withStep(msgs: List<Msg>, r: RunInfo): RunInfo {
            if (!h.progressSteps) return r
            val steps = msgs.asReversed().asSequence().filter { it.sender == agent && it.ts >= r.since }
                .firstNotNullOfOrNull { progressSteps(it.body) } ?: return r
            return r.copy(step = steps.last(), steps = steps.size)
        }

        // [asked]: when the newest open prompt was posted (null: none open).
        // A prompt with no request to hang on is dated from itself — dating it
        // "now" made it a different run on every refresh: a new history record
        // each time, and an elapsed time that kept starting over.
        fun settle(latest: RunInfo?, asked: Long?): RunInfo? = when {
            asked == null -> latest
            latest != null -> latest.copy(state = RunState.NeedsYou)
            else -> RunInfo(RunState.NeedsYou, asked)
        }

        // Threads with replies loaded: like the desktop's thread views.
        for (root in loaded) {
            val key = ViewKey(roomId, root)
            val msgs = view(key)
            val open = viewPrompts(msgs)
            prompts += open.map { it.id }
            // (A stop command is never a request: answered with ✅ when
            // nothing was running, it would stand in for the run it didn't stop.)
            val latest = msgs.asReversed().firstNotNullOfOrNull { m ->
                if (m.isOwn && !isStopCommand(m.body, h)) requestState(h, m, agent)?.let { RunInfo(it, m.ts) } else null
            }
            updates[key] = settle(latest, open.maxOfOrNull { it.ts })?.let { dated(msgs, withStep(msgs, it)) }
        }

        // The room: threaded requests whose replies aren't loaded go by the
        // root's reactions; the latest unthreaded one is the room's run.
        val expectThread = repliesInThreads(roomMsgs, agent, h, isDm, loaded)
        var latestUnthreaded: RunInfo? = null
        for (m in roomMsgs) {
            if (!m.isOwn || isStopCommand(m.body, h)) continue
            val state = requestState(h, m, agent) ?: continue
            val threaded = m.hasThread || m.id in loaded || (expectThread && state == RunState.Working)
            val tk = ViewKey(roomId, m.id)
            if (m.id !in loaded && (threaded || tk in tracked)) updates[tk] = RunInfo(state, m.ts)
            if (!threaded) latestUnthreaded = RunInfo(state, m.ts)
        }
        val open = viewPrompts(roomMsgs)
        prompts += open.map { it.id }
        updates[ViewKey(roomId)] = settle(latestUnthreaded, open.maxOfOrNull { it.ts })?.let { dated(roomMsgs, withStep(roomMsgs, it)) }

        // The protocol wins: several runs on one view → the newest, or one waiting on you.
        // A live run you stopped ([stoppedAt]), in its own session.
        fun stopped(k: ViewKey, r: RunInfo): RunInfo =
            if (r.stopped != null || !r.state.live) r else r.copy(stopped = stoppedAt(view(k), agent, h, r.since))
        val byKey = HashMap<ViewKey, RunInfo>()
        for ((k, found) in protocolRuns(roomId, all, agent, h)) {
            // One you stopped never outranks the session's next run: its
            // status can say `waiting` for good.
            val run = stopped(k, found)
            val old = byKey[k]
            if (old == null || compareValuesBy(run, old, { it.stopped == null }, { it.state == RunState.NeedsYou }, { it.since }) > 0) byKey[k] = run
        }
        for ((k, run) in byKey) updates[k] = dated(view(k), run)
        return Result(updates.mapValues { (k, r) -> r?.let { stopped(k, it) }?.copy(agent = agent) }, prompts)
    }

    /**
     * The agent's last message of the stretch that starts at [since] in a
     * view (ms; never a local echo, never a membership change): what dates
     * a finished run's end. A message more than STALE_RUN_MS after the one
     * before it isn't part of it — by then the run counted as dead
     * ([stalled]) — so a scheduled report the agent posts hours later
     * doesn't make an old run "just finished".
     */
    fun lastWord(msgs: List<Msg>, agent: String, since: Long): Long? {
        var last: Long? = null
        for (t in msgs.filter { it.sender == agent && !it.isLocal && it.isMessage && it.ts >= since }.map { it.ts }.sorted()) {
            if (t - (last ?: since) > History.STALE_RUN_MS) break
            last = t
        }
        return last
    }

    /**
     * How a run that is no longer its view's run ended, going by its own
     * request: the agent's ✅ / ❌ on your message sent at [since] — for a
     * run the agent describes itself, the message [runId] names, and its
     * own final status first. Null while that still says it's going, or
     * when the request isn't loaded. Ended at the agent's last word before
     * the session's next request, else when that one was sent.
     *
     * A view reports one run, its newest request's ([agentUpdates]), so a
     * run that a later request took the view from — queued behind it, or
     * asked while this phone wasn't looking — is never reported finished.
     * Only its own request still says so ([History.settlePast]).
     */
    fun pastRun(roomId: String, all: List<Msg>, key: ViewKey, agent: String, h: Harness, since: Long, runId: String? = null): RunInfo? {
        val msgs = viewMessages(all, key)
        if (!runId.isNullOrEmpty()) {
            val described = protocolRuns(roomId, all, agent, h)
            described.firstOrNull { it.second.runId == runId }?.let { (k, run) ->
                if (k != key || run.state.live) return null
                val next = described.filter { it.first == key && it.second.since > run.since }.minOfOrNull { it.second.since }
                val said = lastWord(if (next == null) msgs else msgs.filter { it.ts < next }, agent, run.since)
                return run.copy(ended = listOfNotNull(run.ended, said).maxOrNull())
            }
        }
        val i = msgs.indices.filter { at ->
            val m = msgs[at]
            m.isOwn && !m.isLocal && !isStopCommand(m.body, h) &&
                if (runId.isNullOrEmpty()) kotlin.math.abs(m.ts - since) <= REQUEST_MATCH_SLACK_MS else m.id == runId
        }.minByOrNull { kotlin.math.abs(msgs[it].ts - since) } ?: return null
        val state = requestState(h, msgs[i], agent)?.takeIf { !it.live } ?: return null
        val next = msgs.drop(i + 1).firstOrNull { it.isOwn && !isStopCommand(it.body, h) && requestState(h, it, agent) != null }?.ts
        val said = lastWord(if (next == null) msgs else msgs.filter { it.ts < next }, agent, since)
        return RunInfo(state, since, agent = agent, ended = said ?: next?.takeIf { it >= since }, runId = runId?.ifEmpty { null })
    }

    /** Runs the agent describes with the protocol, keyed by the view they're in. */
    fun protocolRuns(roomId: String, all: List<Msg>, agent: String, h: Harness): List<Pair<ViewKey, RunInfo>> {
        data class Latest(val msg: Msg, val p: Protocol)
        val latest = HashMap<String, Latest>()
        val openPrompt = HashSet<String>()
        val cost = HashMap<String, Double>()
        for (m in all) {
            if (m.sender != agent) continue
            val p = m.agent ?: continue
            if (p.runState() == null) continue
            val runId = p.run ?: ""
            p.costUsd?.takeIf { it.isFinite() && it >= 0 }?.let { c -> cost[runId] = maxOf(cost[runId] ?: c, c) }
            if (p.choices.isNotEmpty()) {
                if (p.runState() == RunState.NeedsYou) openPrompt += runId
                if (runId in latest) continue
            }
            val old = latest[runId]
            if (old == null || old.p.choices.isNotEmpty() || m.ts >= old.msg.ts) latest[runId] = Latest(m, p)
        }
        return latest.mapNotNull { (runId, l) ->
            val request = all.firstOrNull { it.id == runId }
            // A run belongs to its request's thread: the one the request
            // started, or the one it was asked in (a follow-up in a session).
            // Where the status message sits only decides while the request
            // isn't loaded — in agents.rs `protocol_runs`' order. Going by
            // the status first, a settle edit that landed on a message in
            // another session (the gateway edits whichever it tracked last)
            // filed this run, and its cost, under that session.
            val root = when {
                request == null -> null
                request.hasThread -> runId
                else -> request.threadRoot
            } ?: l.msg.threadRoot
            val target = ViewKey(roomId, root)
            var state = if (runId in openPrompt) RunState.NeedsYou else l.p.runState() ?: return@mapNotNull null
            // One exception to "the protocol wins": the agent's own ✅/❌ on
            // the request closes a run even while a protocol status still
            // says it's going. When the gateway's stream delivery isn't
            // confirmed it sends the response twice and its settle edit lands
            // on whichever message it last tracked, so the working bubble can
            // stay "working" on the wire forever; the ✅ always lands.
            if (state == RunState.Working) {
                request?.let { requestState(h, it, agent) }
                    ?.takeIf { it == RunState.Done || it == RunState.Failed }
                    ?.let { state = it }
            }
            val since = request?.ts ?: l.msg.ts
            target to RunInfo(
                state = state,
                since = since,
                step = l.p.step,
                steps = l.p.steps ?: 0,
                progress = l.p.progress?.coerceIn(0f, 1f),
                agent = agent,
                costUsd = cost[runId],
                model = l.p.model,
                context = l.p.context,
                result = l.p.result,
                // Its newest status message is the final one once it's over
                // (wherever that sits; `agentUpdates` adds the view's say).
                ended = l.msg.ts.takeIf { !state.live && !l.msg.isLocal && it >= since },
                // Until the request is loaded the run is dated from its
                // status message: the id is what says it's still that run.
                runId = runId.ifEmpty { null },
            )
        }
    }

    /**
     * The run an agent's typing stands for (agents.rs `note_agent_typing` +
     * `typing_run`): of your [agents] among those [typing] in a room whose
     * harness says typing means working, the one typing longest — Working,
     * dated from when it started typing ([since]: per agent, null = not
     * known). Claude Code bridges, OpenClaw and generic agents signal work
     * this way; without it they show no run, no Stop and no busy mode at
     * all. Not simply the first one typing: beside a Hermes agent (whose
     * typing is only typing) that was Hermes as often as not, and the
     * bridge at work next to it showed no run.
     */
    fun typingRun(typing: List<String>, agents: Collection<String>, harnessOf: (String) -> Harness, since: (String) -> Long?): RunInfo? {
        val (agent, at) = typing.filter { it in agents && harnessOf(it).typingMeansWorking }
            .mapNotNull { a -> since(a)?.let { a to it } }
            .minWithOrNull(compareBy({ it.second }, { it.first })) ?: return null
        return RunInfo(RunState.Working, at, agent = agent, typing = true)
    }

    /**
     * A room's runs with the typing run where the desktop shows it
     * (`live_run` for the room's key): only while the room has no working /
     * waiting run of its own — a real run says more.
     */
    fun withTyping(runs: Map<ViewKey, RunInfo?>, roomId: String, typing: RunInfo?): Map<ViewKey, RunInfo?> {
        val key = ViewKey(roomId)
        return if (typing == null || runs[key]?.state?.live == true) runs else runs + (key to typing)
    }

    /**
     * The run a session's screen shows, from its [own] reading of the
     * thread and the [roomRuns] the project list goes by (agents.rs
     * `live_run` for a thread key): its own while that's working / waiting,
     * else the agent typing in the room, else its own finished one — with
     * the end the room's look watched ([RunWatch]), which a fresh reading
     * of the messages can't know.
     */
    fun viewRun(roomRuns: Map<ViewKey, RunInfo?>, key: ViewKey, own: RunInfo?): RunInfo? {
        val known = roomRuns[key]
        val mine = own ?: known
        if (mine?.state?.live == true) return mine
        roomRuns[ViewKey(key.roomId)]?.takeIf { it.typing }?.let { return it }
        val watched = known?.takeIf { mine != null && !it.state.live && it.since == mine.since }?.ended
        return if (watched != null) mine?.copy(ended = watched) else mine
    }

    /** Every agent's view of a room's runs, merged (the livelier wins per view). */
    fun roomRuns(
        roomId: String,
        all: List<Msg>,
        agents: List<String>,
        harnessOf: (String) -> Harness,
        isDm: Boolean,
        now: Long,
        tracked: Set<ViewKey> = emptySet(),
    ): Result {
        val merged = LinkedHashMap<ViewKey, RunInfo?>()
        val prompts = ArrayList<String>()
        for (agent in agents) {
            val r = agentUpdates(roomId, all, agent, harnessOf(agent), isDm, now, tracked)
            prompts += r.prompts
            for ((k, run) in r.runs) {
                val old = merged[k]
                if (!merged.containsKey(k) || (old == null && run != null) ||
                    (old != null && run != null && compareValuesBy(run, old, { it.rank().first }, { it.rank().second }) < 0)
                ) {
                    merged[k] = run
                }
            }
        }
        // You stopped it and the agent said so: not running, though its
        // request still carries the working reaction.
        val stopped = LinkedHashMap<ViewKey, RunInfo>()
        for ((k, run) in merged) if (run?.stopped != null) stopped[k] = run
        return Result(merged.mapValues { (_, r) -> r?.takeIf { it.stopped == null } }, prompts, stopped)
    }

    /**
     * Whether a working run has shown no sign of life for STALE_RUN_MS
     * (the desktop's agents.rs `stalled`): it drops from live views and its
     * history record closes as `stalled`. [lastSign] is the run's latest
     * sign of life (the desktop's `last_sign_of_life`: the agent's own
     * messages / typing in the view, never your replies or local echoes).
     */
    fun stalled(run: RunInfo, lastSign: Long, now: Long): Boolean =
        run.state == RunState.Working &&
            now - maxOf(run.since, lastSign) > History.STALE_RUN_MS

    /** Busy-mode prefix for a message to a working agent ("!steer "), or null. */
    fun busyPrefix(h: Harness, mode: BusyMode): String? {
        val name = when (mode) {
            BusyMode.Send -> return null
            BusyMode.Steer -> h.steer
            BusyMode.Queue -> h.queue
        }
        return if (name.isEmpty()) null else h.command(name) + " "
    }

    /**
     * What to send for typed text to an agent: `/cmd` as the harness takes it
     * (`!cmd`), and while it works, the busy mode's prefix. `addressedTo`:
     * the agent ID, for harnesses that want it in front outside DMs.
     */
    fun outgoing(h: Harness, text: String, working: Boolean, mode: BusyMode, addressedTo: String?): String {
        fun addressed(s: String) = if (h.mentionCommands && addressedTo != null) "$addressedTo $s" else s
        if (text.startsWith("//")) return text.substring(1)
        if (text.startsWith("/")) return addressed(h.commandPrefix + text.substring(1))
        if (text.startsWith("!") || !working) return text
        return busyPrefix(h, mode)?.let { addressed(it + text) } ?: text
    }
}

/**
 * When the runs this process has been watching ended. Messages date a
 * finished run's end only from below ([RunInfo.ended]: the agent's last
 * message — and a status message edited from "working" to "done", the
 * protocol's way, keeps the time it was first posted), and "now" only from
 * above: the phone may not have looked for hours. So: a run seen live a
 * moment ago that is finished now ended now; any other ended no earlier
 * than it was last seen live, nor than its last message. Not saved — a new
 * process goes by the messages alone.
 */
class RunWatch {
    private class Seen(val since: Long) {
        /** When the run was last seen live on a timeline that was following the server (0: never). */
        var lastLive = 0L
        var finished = false
        /** The end, when this process watched it happen. */
        var watched: Long? = null
    }

    private val seen = HashMap<ViewKey, Seen>()

    /**
     * Whether the run that began at [since] on [key] was live at a look
     * no more than [WATCHING_MS] before [now], on a timeline following
     * the server: if it's over at this look, it ended just now. Ask
     * before [date], which forgets a run once its view shows another.
     */
    fun watching(key: ViewKey, since: Long, now: Long): Boolean =
        seen[key]?.let { it.since == since && !it.finished && it.lastLive > 0 && now - it.lastLive <= WATCHING_MS } == true

    /**
     * Note one room's [runs] as of [now] and give them back with the
     * finished ones' ends. Call it on every look (the recompute).
     * [following]: whether the timeline is following the server live — not
     * right after a start or a reconnect, when it shows what was stored (a
     * run still "working" from last night) and then catches up: that run
     * did not end the moment the phone caught up.
     */
    fun date(roomId: String, runs: Map<ViewKey, RunInfo?>, now: Long, following: Boolean): Map<ViewKey, RunInfo?> {
        seen.keys.retainAll { it.roomId != roomId || runs[it] != null }
        return runs.mapValues { (key, run) ->
            if (run == null) return@mapValues null
            var s = seen[key]?.takeIf { it.since == run.since }
            if (run.state.live) {
                if (s == null) s = Seen(run.since).also { seen[key] = it }
                if (following) s.lastLive = now
                s.finished = false
                s.watched = null
                return@mapValues run
            }
            // Never seen live here (old history, or a new process): the messages' word.
            if (s == null) return@mapValues run
            if (!s.finished) {
                s.finished = true
                if (following && s.lastLive > 0 && now - s.lastLive <= WATCHING_MS) s.watched = now
            }
            val end = s.watched ?: maxOf(run.ended ?: 0L, s.lastLive).takeIf { it > 0 }
            run.copy(ended = end)
        }
    }

    companion object {
        /**
         * Looks this close together count as watching: the stalled-run sweep
         * looks once a minute, and every message in between. A longer gap
         * means the process slept (Doze) while the run went on.
         */
        const val WATCHING_MS = 2 * 60 * 1000L
    }
}

enum class BusyMode(val label: String) {
    Send("Send"), Steer("Steer"), Queue("Queue");

    companion object {
        fun available(h: Harness) = entries.filter { it == Send || Runs.busyPrefix(h, it) != null }
    }
}
