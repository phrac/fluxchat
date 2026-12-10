//! A run against a real homeserver, for SDK upgrades: unit tests can't say
//! whether sliding sync, the encrypted store, timelines and threads still
//! work together. Ignored unless asked for, and it needs a throwaway server
//! that allows registration (android/testing/README.md starts one):
//!
//! ```bash
//! FLUXCHAT_TEST_HOMESERVER=http://localhost:8008 \
//!   cargo test -p fluxchat-core live_ -- --ignored --nocapture
//! ```
//!
//! For the store migration an upgrade brings, run it in two builds over
//! one folder: `FLUXCHAT_LIVE_DIR=/some/dir FLUXCHAT_LIVE_PHASE=seed` on the
//! old SDK (it stops after the thread and leaves both stores), then
//! `FLUXCHAT_LIVE_PHASE=resume` on the new one: the old stores must open,
//! history must still read, and both must still be able to talk.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use matrix_sdk::Client;

use crate::models::MessageInfo;
use crate::timeline::{get_or_create_for_key, send_text, thread_key, RoomTimelines};

const WAIT: Duration = Duration::from_secs(40);

/// What the timelines last sent, by view key.
type Views = Arc<Mutex<HashMap<String, Vec<MessageInfo>>>>;
const ALICE_KEY: [u8; 32] = [7u8; 32];
const BOB_KEY: [u8; 32] = [9u8; 32];

/// What `seed` leaves for `resume`.
#[derive(serde::Serialize, serde::Deserialize)]
struct Seeded {
    alice: matrix_sdk::authentication::matrix::MatrixSession,
    bob: matrix_sdk::authentication::matrix::MatrixSession,
    room: String,
    thread: String,
}

/// A user back from its saved session and store, as after a restart.
async fn restored(
    homeserver: &str,
    session: matrix_sdk::authentication::matrix::MatrixSession,
    store: std::path::PathBuf,
    key: &[u8; 32],
) -> User {
    let client = crate::auth::build_client_at(homeserver, Some(homeserver), key, store)
        .await.expect("the store opens again");
    client.restore_session(session).await.expect("restore");
    started(client).await
}

impl User {
    async fn stop(self) {
        self.sync.stop().await;
        self.timelines.clear().await;
        drop(self);
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// One signed-in user: client, sync, timelines, and what the timelines sent.
struct User {
    client: Client,
    sync: matrix_sdk_ui::sync_service::SyncService,
    timelines: RoomTimelines,
    views: Views,
}

fn watched() -> (RoomTimelines, Views) {
    let views: Views = Default::default();
    let timelines = RoomTimelines::default();
    let into = views.clone();
    timelines.set_sink(Arc::new(move |key, msgs| {
        into.lock().unwrap_or_else(|e| e.into_inner()).insert(key, msgs);
    }));
    (timelines, views)
}

async fn started(client: Client) -> User {
    client.event_cache().subscribe().expect("event cache");
    let sync = crate::sync_service::create_sync_service(&client).await.expect("sync service");
    let (timelines, views) = watched();
    User { client, sync, timelines, views }
}

async fn register(homeserver: &str, name: &str, store: std::path::PathBuf, key: &[u8; 32]) -> User {
    use matrix_sdk::ruma::api::client::account::register::v3::Request;
    use matrix_sdk::ruma::api::client::uiaa::{AuthData, Dummy};
    let client = crate::auth::build_client_at(homeserver, Some(homeserver), key, store).await.expect("client");
    let mut request = Request::new();
    request.username = Some(name.to_string());
    request.password = Some("live-test-password".to_string());
    request.auth = Some(AuthData::Dummy(Dummy::new()));
    client.matrix_auth().register(request).await.expect("registration (is it enabled on the test server?)");
    if client.user_id().is_none() {
        client.matrix_auth().login_username(name, "live-test-password").send().await.expect("login");
    }
    started(client).await
}

impl User {
    /// The first row of `key`'s view that `wanted` accepts, once there is one.
    async fn row(&self, key: &str, what: &str, wanted: impl Fn(&MessageInfo) -> bool) -> MessageInfo {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let found = self.views.lock().unwrap_or_else(|e| e.into_inner())
                .get(key).and_then(|rows| rows.iter().find(|m| wanted(m)).cloned());
            if let Some(row) = found {
                return row;
            }
            if tokio::time::Instant::now() > deadline {
                let rows: Vec<String> = self.views.lock().unwrap_or_else(|e| e.into_inner())
                    .get(key).map(|rows| rows.iter()
                        .map(|m| format!("{} {:?} utd={} {:?}", m.event_id, m.row_kind, m.utd.is_some(), m.body))
                        .collect())
                    .unwrap_or_default();
                panic!("{what}: never showed up in {key}. It holds: {rows:#?}");
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

fn readable(body: &'static str) -> impl Fn(&MessageInfo) -> bool {
    move |m| m.body == body && m.utd.is_none() && m.event_id.starts_with('$')
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn live_encrypted_room_thread_and_restart() {
    let Ok(homeserver) = std::env::var("FLUXCHAT_TEST_HOMESERVER") else {
        eprintln!("FLUXCHAT_TEST_HOMESERVER not set: nothing run");
        return;
    };
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let phase = std::env::var("FLUXCHAT_LIVE_PHASE").unwrap_or_default();
    let dir = match std::env::var("FLUXCHAT_LIVE_DIR") {
        Ok(dir) => std::path::PathBuf::from(dir),
        Err(_) => std::env::temp_dir().join(format!("fluxchat-live-{nanos}")),
    };
    if phase == "resume" {
        return resume(&homeserver, &dir).await;
    }
    let (alice_key, bob_key) = (ALICE_KEY, BOB_KEY);
    let alice = register(&homeserver, &format!("alice{nanos}"), dir.join("alice"), &alice_key).await;
    let bob = register(&homeserver, &format!("bob{nanos}"), dir.join("bob"), &bob_key).await;
    let bob_id = bob.client.user_id().unwrap().to_string();

    // An encrypted room with both in it.
    let (room, _) = crate::rooms::create_room(&alice.client, "live test", None, false, true, false, &[bob_id], None)
        .await.expect("create room");
    let room_id = matrix_sdk::ruma::RoomId::parse(&room).unwrap();
    bob.client.join_room_by_id(&room_id).await.expect("join");
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let joined = match alice.client.get_room(&room_id) {
            Some(r) => r.joined_members_count() >= 2,
            None => false,
        };
        if joined && bob.client.get_room(&room_id).is_some() {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "the room never synced to both");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // A message through the view's Timeline arrives decrypted on the other side.
    get_or_create_for_key(&bob.client, &bob.timelines, &room).await.expect("bob's room view");
    send_text(&alice.client, &alice.timelines, &room, "hello from **alice**", None, true).await.expect("send");
    let hello = bob.row(&room, "alice's message", readable("hello from **alice**")).await;
    let sent = alice.row(&room, "alice's own message", readable("hello from **alice**")).await;
    assert_eq!(hello.event_id, sent.event_id);

    // A thread on it: the reply shows in the other side's thread view, and
    // not as a row of its own in the room.
    let thread = thread_key(&room, &hello.event_id);
    send_text(&bob.client, &bob.timelines, &thread, "a reply in the thread", None, true).await.expect("thread send");
    get_or_create_for_key(&alice.client, &alice.timelines, &thread).await.expect("alice's thread view");
    let reply = alice.row(&thread, "bob's thread reply", readable("a reply in the thread")).await;
    assert_eq!(reply.thread_root.as_deref(), Some(hello.event_id.as_str()));
    bob.row(&thread, "bob's own thread reply", readable("a reply in the thread")).await;

    if phase == "seed" {
        let seeded = Seeded {
            alice: alice.client.matrix_auth().session().expect("session"),
            bob: bob.client.matrix_auth().session().expect("session"),
            room: room.clone(),
            thread: thread.clone(),
        };
        std::fs::write(dir.join("seeded.json"), serde_json::to_vec(&seeded).unwrap()).expect("seeded.json");
        alice.stop().await;
        bob.stop().await;
        eprintln!("seeded {}", dir.display());
        return;
    }

    // Presence goes through the client (0.19: sync requests carry it).
    crate::messages::set_own_presence(&alice.client, false).await.expect("presence off");
    crate::messages::set_own_presence(&alice.client, true).await.expect("presence on");

    // A second message, deleted: the other side sees it go.
    send_text(&alice.client, &alice.timelines, &room, "soon gone", None, true).await.expect("send");
    let gone = bob.row(&room, "the message to delete", readable("soon gone")).await;
    crate::messages::delete_message(&alice.client, &room, &gone.event_id).await.expect("delete");
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let still = bob.views.lock().unwrap().get(&room)
            .is_some_and(|rows| rows.iter().any(|m| m.event_id == gone.event_id && m.body == "soon gone"));
        if !still {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "the deletion never reached the other side");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Restart: the encrypted store opens again with its key, the session is
    // restored without discovery, and history is readable.
    let session = alice.client.matrix_auth().session().expect("session");
    alice.stop().await;
    let alice = restored(&homeserver, session, dir.join("alice"), &alice_key).await;
    get_or_create_for_key(&alice.client, &alice.timelines, &room).await.expect("room view after restart");
    alice.row(&room, "history after a restart", readable("hello from **alice**")).await;
    get_or_create_for_key(&alice.client, &alice.timelines, &thread).await.expect("thread view after restart");
    alice.row(&thread, "the thread after a restart", readable("a reply in the thread")).await;

    // A wrong key must not open the store.
    alice.stop().await;
    assert!(
        crate::auth::build_client_at(&homeserver, Some(&homeserver), &[1u8; 32], dir.join("alice")).await.is_err(),
        "the store opened with the wrong key"
    );

    bob.stop().await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// Stores an older build wrote (`seed`), opened by this one.
async fn resume(homeserver: &str, dir: &std::path::Path) {
    let seeded: Seeded = serde_json::from_slice(&std::fs::read(dir.join("seeded.json")).expect("seeded.json: run the seed phase first"))
        .expect("seeded.json");
    let (room, thread) = (seeded.room.clone(), seeded.thread.clone());
    let alice = restored(homeserver, seeded.alice, dir.join("alice"), &ALICE_KEY).await;
    let bob = restored(homeserver, seeded.bob, dir.join("bob"), &BOB_KEY).await;

    // What was written before still reads, in the room and in the thread.
    for user in [&alice, &bob] {
        get_or_create_for_key(&user.client, &user.timelines, &room).await.expect("room view");
        get_or_create_for_key(&user.client, &user.timelines, &thread).await.expect("thread view");
        user.row(&room, "the message from before the upgrade", readable("hello from **alice**")).await;
        user.row(&thread, "the thread reply from before the upgrade", readable("a reply in the thread")).await;
    }
    // And the two can still talk: the sessions and room keys came across.
    send_text(&alice.client, &alice.timelines, &room, "after the upgrade", None, true).await.expect("send");
    bob.row(&room, "a message sent after the upgrade", readable("after the upgrade")).await;
    send_text(&bob.client, &bob.timelines, &thread, "and in the thread", None, true).await.expect("thread send");
    alice.row(&thread, "a thread reply sent after the upgrade", readable("and in the thread")).await;
    alice.stop().await;
    bob.stop().await;
    eprintln!("resumed {}", dir.display());
}
