# Hermes Agent: agent protocol support

Six patches for [Hermes Agent](https://github.com/NousResearch/hermes-agent) that make it send the [fluxchat agent protocol](../../docs/agent-protocol.md) on Matrix. 0001 and 0002 are ready to propose upstream; they haven't been sent. 0003 and 0004 fix bugs they expose and are ours alone until the other two land. 0005 is the session bridge — a feature, not a protocol fix, and ours alone. 0006 is not about the protocol at all: it fixes the gateway bug that made the agent's messages undecryptable every few days, and is worth proposing upstream on its own.

## What they do

**0001: approvals.** Exec-approval prompts carry `org.fluxchat.agent` with `state: "waiting"` and their choices, labelled with the prompt's own (localized) action labels: `{"key": "✅", "label": "Allow once"}`. When the prompt is resolved by a reaction, or expires, the adapter edits it to `state: "working"`, so clients drop the buttons. Without this, clients have to notice the bot taking its reactions back.

**0002: run state, progress and spend.**
- Hermes's tool-progress message (the one it edits a line per tool) carries `state: "working"`, the request it belongs to (`run`), the latest step (the line without its emoji) and the step count.
- The final reply carries `state: "done"` or `"failed"`, plus the model, the share of the context window in use, the session's estimated spend (`cost_usd`; left out when Hermes can't price the model) and the run's one-line outcome (`result`). The Matrix platform hint tells the agent to open its final reply with an outcome headline ("Deployed v0.2.0", "2 tests still failing"); `result` is that first line, stripped of heading/bold markup and capped at 240 chars — the headline is the agent's, the emitter only trims it.
- When the run ends, the adapter edits the progress message to the same final state, so it never stays "working". That includes runs whose answer was streamed, and runs that were stopped.
- Approval prompts name the run they hold up.

**0003: settle runs the gateway died on.** A gateway killed mid-run never reaches `on_processing_complete`, so its 👀 stays on the request and its working bubble stays `state: "working"` on the wire forever — fluxchat shows the run as running until its own stall sweep. The adapter now persists in-flight runs (👀 event ids + bubbles) to `in_flight_runs.json` in its store dir and, on the next connect, redacts the leftover 👀s and edits the leftover bubbles to `failed` ("interrupted by a gateway restart"). Crash-safe: re-settling after a crash between write and clear is a no-op on both signals.

**0004: settle the first working bubble, not the last tracked send.** 0002 tracked the run's settle target as "the most recent message sent with `state: working`", but later working sends (a step log, a heartbeat) are progress, not the bubble. When the queued-follow-up path ("final stream delivery not confirmed; sending first response before continuing") sent one, the run-end edit chased it and settled the wrong message; the real bubble stayed `state: "working"` on the wire forever (The Battlefront, 2026-10-12). The tracker now remembers only the FIRST working message per (room, run); edits of the bubble itself still refresh its remembered text, so 0003's restart-settle still lands the latest progress.

**0005: session bridge — mirror local sessions into one room.** Desktop/TUI/webui-born Hermes sessions never touch Matrix, so fluxchat can't see or steer them (gateway sessions show up in the Hermes sidebar because they share the session DB; the other direction was missing). The patch adds `gateway/session_bridge.py`, a gateway watcher that polls the session store and mirrors every eligible local session into ONE room as a thread: the thread root announces the session (title, source, started), user rows and final replies ride in as thread replies, and each run raises a `⏳ Working…` bubble that is settle-edited with the same `org.fluxchat.agent` semantics as 0002/0004 — zero fluxchat client changes. The room is identified by the `org.hermes.sessions` state event (`{"version": 1, "sources": [...]}`), never its title; the bridge sets the marker itself when it creates the room. Matrix-origin sessions (they already have their own rooms) and draft sessions (no user message yet) are excluded. Inbound: a thread reply from a controller account (`session_bridge_controllers`) resumes that session headlessly; the bridge's own events are output and never echo back as input, and the adapter drops foreign events for the bridge room so gateway session machinery never answers there. One wire quirk worth knowing: Tuwunel's canonical JSON rejects float numbers in unencrypted PDUs and fluxchat's serde requires `cost_usd` to be a number — so cost rides `cost_usd` only when it's integral; sub-dollar costs fold into the result headline (`($0.42)`). Config: `matrix.extra.session_bridge{,_room,_sources,_invite,_controllers,_backfill_days}`. Tests: `tests/gateway/test_session_bridge.py` (17).

**0006: Matrix sends from other processes go through the running gateway.** A Matrix device has one crypto store, and the gateway's client keeps its Olm sessions in memory (mautrix `PgCryptoStore._olm_cache`). `hermes send` and kanban workers have no live adapter, so they opened a second, ephemeral `MatrixAdapter` on the same store, sent, and disconnected. That send advances an Olm session on disk which the gateway never rereads; the gateway's next room-key share then reuses an Olm message index, the recipient's client rejects it (`MissingMessageKey` in fluxchat's log, among `InvalidMAC`s for the other sessions), and every message of that megolm session reads "can't decrypt — missing session key" until the session rotates. Nothing on the receiving side can recover it. The patch adds a `matrix-send` verb to the gateway's control socket (`gateway/outbound/via_gateway.py`): outside the gateway's process `_send_matrix_via_adapter` hands the send to the gateway, which sends through the caller's profile's live adapter. A gateway that was reached and didn't send (an older one without the verb, a timeout, a failed send) is an error, never a second client; only when no gateway holds the adapter does the caller connect on its own, as before. **Restart the gateway after applying**: a patched `hermes send` refuses to open a second client beside a gateway that predates the verb.

0006 was made against our patched tree (upstream as of 2026-12-10 with 0001–0005 rebased onto it), not `38880bd2f1`: it touches only `gateway/outbound/`, `gateway/control_dispatch.py` and `gateway/run_bootstrap.py`, none of which the other patches change. Its tests: `pytest -q tests/gateway/outbound/test_matrix_send_via_gateway.py` (8 pass; the 219 other tests under `tests/gateway/outbound` and the control-socket tests pass as before, and `test_send_message_slack.py::test_slack_dm_resolution_error_never_echoes_the_proxy_password` fails with and without it).

Only adapters that declare `AGENT_STATUS = True` get the metadata, and only Matrix does. Other platforms see no change, and Matrix clients that don't know the key see what they see today. The 👀 / ✅ / ❌ reactions are unchanged.

With 0002 applied, fluxchat shows the run's steps from the protocol rather than parsing them out, and [budgets](../../docs/agents.md#budgets) see what Hermes spends.

## Apply and test

Made against `NousResearch/hermes-agent` at `38880bd2f1` (regenerated there on 2026-10-10 so 0002 also carries the Matrix platform-hint guidance for writing the result headline; first regenerated 2026-10-09 with the run result added, earlier revision `76534243`).

```bash
cd hermes-agent
git am path/to/fluxchat/integrations/hermes/000*.patch
pytest -q tests/gateway/test_agent_status.py tests/gateway/test_matrix_agent_protocol.py tests/gateway/test_matrix_settle_orphaned_runs.py
```

Results here, with the `matrix`, `messaging`, `slack` and `telegram` extras and the `dev` and `test` groups installed (`uv sync --frozen`):
- The 22 new tests pass (0003 adds `tests/gateway/test_matrix_settle_orphaned_runs.py`, 3 tests; 0004 adds 2 more there).
- Hermes's gateway tests for Matrix, approvals, progress, final delivery, streaming and turns (111 files): 999 pass.
- One fails, `test_update_streaming.py::…::test_gateway_flag_enables_gateway_prompt_for_stash`. It fails without the patches too.

## Pull request text

> **Matrix: agent protocol run state, progress and approvals**
>
> Matrix clients only see a Hermes run as reactions, a progress message and text, so they guess at its state, can't tell an approval prompt from a message, and never learn its spend. This adds an optional, namespaced `org.fluxchat.agent` object to the messages Hermes already sends:
>
> - the tool-progress message: `state: "working"`, `run` (the request's event ID), `step`, `steps`;
> - the final reply: `state: "done"` / `"failed"`, `model`, `context`, `cost_usd` (session total, only when priced), `result` (the reply's first line — the Matrix prompt hint asks the agent to open with a one-line outcome, so it reads as a headline, not a transcript fragment);
> - when the run ends, the progress message is edited to the final state;
> - approval prompts: `state: "waiting"`, the choices (reaction key + the prompt's own label) and the run, edited to `working` once resolved or expired.
>
> - Opt-in plumbing: adapters declare `AGENT_STATUS = True` (Matrix only) and read `metadata["fluxchat_agent"]` in `send()` / `edit_message()`. `gateway/agent_status.py` builds the fields.
> - No behaviour change for other platforms or for clients that ignore the key; reactions are untouched.
> - Tests: `tests/gateway/test_agent_status.py`, `tests/gateway/test_matrix_agent_protocol.py`.
>
> Spec: https://github.com/phrac/fluxchat/blob/main/docs/agent-protocol.md (draft, aiming for an MSC).
