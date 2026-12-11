# AI agents

fluxchat is a Matrix client, and it treats the AI agents you talk to over Matrix as first-class: you can see what they're doing, steer or stop them, answer their approvals, and follow every run across your rooms. It works with any agent harness that has a Matrix front end. What each one does is described by a [harness profile](#harness-profiles): Hermes Agent, OpenClaw and Claude Code (through a Matrix bridge) are built in, and a new one is a small TOML file.

## Mark someone as an agent

Click the agent's name or avatar to open its profile and turn on **AI agent**, then pick its **Harness** (Hermes Agent, OpenClaw, Claude Code (Matrix channel), Generic agent, or one you added). It gets an *AI agent* badge, and it's listed in **Settings → Preferences → AI agents**, where you can change its harness or remove it.

The list of agents and their harnesses is saved to your Matrix account (account data, `org.fluxchat.agents`), so it follows you to fluxchat on other computers and to the [Android app](android.md). A change on one device shows up on the others.

A room with an agent in it (a DM with your agent, or a room it's in) gets everything below. fluxchat also keeps those rooms' timelines loaded in the background, so it knows about runs in rooms you aren't looking at.

## The agent chip

The room header shows the agent next to the room name: a robot icon, its name, and what it's doing: **idle**, **working · 3m** with a progress bar, or **waiting on you**, plus its model and context use when it reports them. Hover it for the current step. Click it for:

- **Stop the run** (while it works, if the harness has a stop command);
- **Tell me when it's done**;
- the harness's quick commands (Hermes: Status, Usage and cost, Context window, Switch model, New session);
- **All agent runs**, and the agent's profile.

## Commands

The agent's commands work with `/`, the way you'd type them anywhere else, and go out the way its harness expects: Hermes takes `!goal`, `!stop`…; OpenClaw takes `/stop` as text, starting with its mention in rooms.

- Typing `/` lists the agent's commands first (marked with a robot icon), then fluxchat's.
- Where both have a command with the same name (`/status`, `/sessions`, `/help`), the agent's wins in its rooms.
- Commands only fluxchat has (`/me`, `/gif`, `/snippet`…) still work as usual.
- Anything else that starts with `/` goes to the agent too, so its skills work (`/arxiv …`).
- `//text` still sends `/text` as a plain message, and you can type `!command` yourself.

## Runs

A run is one request and the agent's work on it. fluxchat shows its state, **working**, **needs you**, **done** or **failed**, from whatever the agent gives: the [agent protocol](agent-protocol.md) when it uses it, else its harness's signals (Hermes reacts 👀 / ✅ / ❌ to your message; OpenClaw and the Claude Code channel type while they work).

- The "N replies" row under your request shows the state. The agent's own 👀 / ✅ / ❌ on your message are left out of its reactions there, since the row already says it (anyone else's reactions still show).
- Agents that answer in a thread on your request (Hermes, by default) have the run in that thread from the moment they pick it up: its bar, Stop and Steer / Queue go to the thread, which is where the agent's session for it is. fluxchat learns this per room from how the agent answered your last finished request, and falls back to the harness's habit (`reply_in_thread`).
- The thread's entry in the room list gets a coloured dot while it's working, waiting for you, or failed; a room with a run waiting for you gets a yellow dot.
- The status bar shows **2 running · 1 waiting** across all rooms; click it for the Runs dialog.

### Follow new threads

When the agent starts a thread on a message you just sent in the room you're in, the thread opens beside the room by itself (reusing the room's thread pane if one is open). You stay in the room. For an agent that answers in threads, the thread opens as soon as it picks up your message, so its progress shows there from the start. Turn this off in **Settings → Preferences → AI agents → Open agent threads as they start**.

### The run bar

While the agent works on the thread (or room) you're looking at, a bar above the message box shows it: the time so far, the current step, and a progress bar (filled when the agent says how far along it is, moving otherwise). It has:

- **Stop**: interrupts the run, when the harness has a command for it.
- **🔔**: tell me when it's done (a desktop notification when it finishes, even if it's quick).
- **Next message** (harnesses with steer / queue, like Hermes): what a message you send while it's working does.
  - **Send**: a plain message; the agent's own setting decides (Hermes redirects the run by default).
  - **Steer**: read after its next step, without stopping.
  - **Queue**: runs as the next turn, after this one.

  The choice is remembered. Panes that aren't focused show the state and Stop.

In a room whose run is in a thread that isn't on screen, the room's message box shows that run instead: **fbhermes is working in "now the same scene at dusk"**. Click the name of the thread to open it; Stop goes to the thread.

### Notifications

- When an agent asks for approval or a choice, you're notified even with *mentions only* on, unless you're looking at the room. On Linux and macOS the notification has the choices as buttons (and **Stop**), so you can answer without opening fluxchat.
- When a run of 30 seconds or more finishes (or fails), you're notified unless you're looking at it. Turn this off in **Settings → Preferences → AI agents → Notify when a run finishes**; the 🔔 still works for runs you pick.

## Several agents in a room

A room can have more than one agent: a researcher, a coder and a reviewer, say. fluxchat follows each one's runs separately, and the room header shows a chip per agent with its own state.

- **Who you're talking to** is outlined in the header and picked in the **To** switch above the message box: commands (`/stop`…) and the run controls go to that agent, the way its harness expects. By default it's the agent on the run you're looking at, else the one that spoke last. Click an agent's chip to talk to it (and open its menu).
- **Hand-offs:** when one agent's message addresses another ("@coder can you take the tests?"), the message shows **researcher handed off to coder**. Click it to talk to the one it went to.

### Ask them all and compare

Click **Ask all** next to the **To** switch, then send your task. Every agent in the room gets its own copy that mentions only that agent (`@Hermes which index should orders use?`). Each one answers in its own thread and session, and doesn't see the others' answers. Commands (`/stop`, `!status`) still go only to the agent you're talking to. **Ask all** turns itself off after one task.

**Compare answers** opens with one column per agent: its state, how long it took, what it cost, and its answer (step logs left out). The columns fill in as the agents work. **Open** takes you to an agent's thread, or to its reply if it answered in the room. **Open threads side by side** puts every thread in a new window, a pane each, so you can follow up with each agent. You can get back to the room's latest comparison from the agent chip menu (**Compare answers**). Comparisons last until you quit.

Agents over their [budget](#budgets) are left out, and the dialog says so. This needs agents that answer only when mentioned. That's Hermes's default outside DMs; in rooms where an agent answers everything (Hermes's `MATRIX_FREE_RESPONSE_ROOMS`), each agent would get every copy.

## Review what agents change

When an agent posts a diff (a `git diff` in a code block, or a `.diff` / `.patch` file), the message gets a **Review changes · 3 files +40 −12** button. It opens a review: the changed files on the left, each file's diff with old and new line numbers on the right, additions and deletions coloured.

- If the agent is waiting on an approval for it, the review shows that prompt's choices (**Approve once**, **Deny**…), and picking one answers the prompt.
- Otherwise **Approve** and **Request changes** reply in the thread, with your comment if you wrote one.

## The task board

In a room with an agent, the **Threads** panel (header button) becomes **Runs**: every thread is a run, with its state, how long it ran, and its current step. Runs waiting on you and running ones come first. **Active** shows only what's still going; **All** shows everything.

## All your runs

**Agent runs** (the status bar's run count, the agent chip menu, or the palette) lists every run across your rooms: waiting on you, working, then the ones that finished in the last few hours (by when they finished — a long run doesn't drop off the list the moment it ends), with the room and current step. Click one to open it. An agent that shows it's working only by typing (the OpenClaw, Claude Code and Generic profiles) counts as running here and in the status bar for as long as it types.

Type in the search box to find runs by title, room, agent, how they ended, or **anything said in them**: the request, the agent's answers, your follow-ups. A run found by its text shows the matching line under it. Each run's text is kept encrypted on this computer, up to the first 16 KB and last 48 KB. When a run ends in a thread you never opened, fluxchat fetches that thread from the server. Runs from before this feature are fetched the first time you search. Under **History** are the runs fluxchat saw happen, newest first, with how they ended and how long they took, and the model and cost at the end when the agent reports them. A run's length is measured to when it actually ended (the agent's last message, or the moment fluxchat saw it finish) — not to when you next opened the app — and its model and cost come from that run's own session, never from another session in the same room. The ⬇ button on any run exports its thread as a Markdown transcript (with the run's details at the top). The history is kept encrypted on this computer.

The **⬇** beside a run saves it as a Markdown transcript. On a History row that is the row's own run: its details on top and, in a room without threads (a DM), only its stretch of the conversation — from its request to the next one — not the whole room. A thread is saved whole.

A run that shows no sign of life for two hours while "working" (no new message from the agent, no new reply **from the agent** in its thread, and it isn't typing right now) is no longer counted as running: the agent most likely restarted without taking back its 👀. Your own replies in the thread don't keep a dead run alive. It moves to History as **stalled**.

A run you stop is over as soon as the agent answers your stop command (`!stop` for Hermes — the run bar's **Stop** sends it). Hermes leaves its 👀 on a request it was told to stop, so the reaction alone would keep saying "working"; fluxchat goes by the answer instead ("⚡ Stopped. You can continue this session."). The run bar goes away, the run leaves the running count, and it's filed in History as **stopped**, ended when you said stop. A stop only ends the run of the session it was said in: one thread's `!stop` doesn't touch another thread's run, and a stop the agent never answered ends nothing. Your next request in the session is a new run.

Lone commands like `!usage` or `!status` aren't runs and don't go into the history; a command with a task (`!goal ship the release`) does.

**Watch in a window** opens a new window tiling the active runs, one pane each. It follows: runs that start later get a pane in it too (up to six), and it goes on following after a restart. Use it as a dashboard on a second screen, or switch to it with **Ctrl+B n**.

## Budgets

Give an agent a spend limit in **Settings → Preferences → AI agents**: dollars per day, week or month. Leave it empty for no limit.

- At 80% you get a desktop notification, and a yellow bar above the message box in its rooms says how much is used.
- Past the limit the bar turns red, and a new task to that agent waits for you to click **Send anyway** (once per period). Commands (`!stop`, `/usage`…) always go through, and **Ask all** leaves the agent out.
- The agent chip menu shows how much is used.

Spend is added up from the cost the agent reports through the [agent protocol](agent-protocol.md) (`cost_usd`). That's the running total of the agent's session, so each run counts what it added. Agents that don't report cost show no spend. Released Hermes doesn't report it yet; with the [Hermes patches](../integrations/hermes) applied, it does.

## Progress, answers and runtime

- Once an agent has answered, everything it did on the way — tool calls, notes, heartbeats — folds under one line above the answer: **fbhermes · Worked for 3m · 14 steps · 2 notes**. Click it to open the work, click again to shut it. A fold you opened lists every step of its tool logs, one per line, with the commands it ran drawn as code. While a run is still going its work is shown, under a **Working · N steps** line that folds it the same way. Going to a message inside a fold (a search hit, a link) opens it. To have the work shown in full by default, turn off **Settings → Preferences → AI agents → Fold an agent's work once it has answered**; the line stays, so you can still fold a turn by hand.
- Progress posted as a message of steps, a line per tool ("📖 Reading notes.md", "🔍 Searching the web for …"), is folded to **N steps** plus the latest one. Click to see them all. Terminal commands the agent posts as code blocks, and the "(×2)" it adds for a repeated one, count as steps too.
- Long answers (over 30 lines) are folded to their first screenful, with **Show full answer**.
- Code blocks have a **copy** button; diffs (`git diff` output, tagged or not) are highlighted.
- PDFs show their first page.
- Model, context use, cost and working directory show in the agent chip and the status bar, from the [agent protocol](agent-protocol.md) or Hermes's runtime footer (`/footer on`), which is taken off the answers.

## Approvals and choices

When an agent asks for approval (a command it considers dangerous) or offers a choice (`/model`, `/reasoning`…), fluxchat shows the options as buttons on the message: **Approve once**, **For this session**, **Always**, **Deny**, or the options by name. Clicking one sends the reaction the agent waits for; it stays lit until the agent acts on it. This works for agents that offer choices as reactions on their own message (Hermes, the Claude Code channel) and for the [agent protocol](agent-protocol.md)'s `choices`. Prompts older than an hour show as ordinary reactions, and so do prompts that are over: the agent has posted after it (a status line like Hermes's "⏳ Working — 3 min" doesn't count), or it was edited to say so (Hermes's "⌛ Approval timed out…").

Some agents ask questions as plain text and take your reply as the answer: Hermes's "❓ Which docs should I index?" with numbered options. While one is waiting (nobody has posted after it), the run shows **waiting on you**, you're notified, and the options appear as buttons under the question; a button sends its number, which is what the agent expects. You can also just type your answer. A question without options asks you to reply below.

## Your prompts

- **Ctrl+R** searches what you've sent (the palette in `<` mode): pick one to put it back in the message box.
- `/snippet <name> <text>` saves a prompt you use often; it shows first in Ctrl+R. `/snippet` lists them, `/unsnippet <name>` removes one.

Your history and snippets are kept encrypted on this computer, like the media cache.

## Spotting agents

If someone in a room acts like an agent you haven't marked (they react 👀 / ✅ to several of your messages, post prompts they react to themselves, post step logs or agent-protocol fields), a bar above the message box says **… looks like an AI agent (Hermes Agent)** with the harness it matches. **Mark as agent** marks it with that harness; **It isn't** stops the suggestion for that person.

## Voice

Hold the 🎤 to talk: the voice message is sent when you let go, into the thread you're in. A quick tap records until you tap again, then lets you listen before sending. Agents that take voice notes (Hermes does) get it as a prompt.

## Harness profiles

A harness profile tells fluxchat how one agent framework behaves on Matrix. Profiles are TOML files in fluxchat's data folder, under `agents/` (`~/.local/share/fluxchat/agents/` on Linux, `~/Library/Application Support/fluxchat/agents/` on macOS, `%APPDATA%\fluxchat\agents\` on Windows). The built-in ones are written there on first start; edit them, or copy one to describe another harness. Files are read at start, and a file with a built-in's `id` replaces it.

| Built in | Commands | Working | Done / failed | Approvals |
|---|---|---|---|---|
| Hermes Agent | `!name` | 👀 on your message | ✅ / ❌ on it | reactions on its prompt: ✅ 🌀 ♾️ ❌ |
| OpenClaw | `/name`, with its mention in rooms | typing (and its ack reaction) | — | ✅ / ❌ |
| Claude Code (Matrix channel) | — | typing | — | ✅ / ❌ on the permission prompt |
| Generic agent | `/name` | typing | — | the agent protocol |

Every field is optional; leave out what doesn't apply. A file with a built-in's `id` (like the copies fluxchat puts in the folder) only needs what you change: anything it leaves out comes from the built-in, so newer settings reach older copies.

```toml
id = "my-harness"            # how agents refer to it
name = "My harness"          # shown in the picker
about = "One line about it"
url = "https://…"

command_prefix = "/"         # "!" → !stop, "/" → /stop as text
mention_commands = false     # outside DMs, start commands with the agent's ID
stop = "stop"                # command names, without prefix; "" = none
steer = ""
queue = ""

working_reaction = ""        # reactions on your request; "" = not used
done_reaction = ""
failed_reaction = ""
typing_means_working = true  # the agent typing = working
reply_in_thread = false      # answers in a thread on your request (outside DMs)
question_prefix = ""         # text questions start with this ("❓"); answered by replying
prompt_over_markers = []     # a prompt edited to start with one of these is over (["⌛"])

progress_steps = true        # progress as "emoji step" lines
runtime_footer = false       # "model · 42% · ~/dir" under answers

approvals = [ { emoji = "✅", label = "Approve" }, { emoji = "❌", label = "Deny" } ]
menu = [ { label = "Status", command = "status" } ]
commands = [ { name = "stop", description = "Stop the run" } ]
```

For an agent or harness you write yourself, the cleanest route is the [agent protocol](agent-protocol.md): a few fields in its messages, and fluxchat needs no guessing at all.

**pi** and other harnesses without a Matrix front end yet: give them one (a small bridge or bot, or ask your agent to write it), then describe it with a profile or have it speak the agent protocol.

## Matrix first

fluxchat speaks Matrix and only Matrix: one open, encrypted, self-hostable protocol, with bridges to most other chat networks. If you want fluxchat on another platform, have your agent build it and send us a pull request.
