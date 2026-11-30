#![cfg(all(feature = "macros", feature = "persistence", feature = "project_dir"))]
use std::time::Duration;

use serde::{Deserialize, Serialize};
use theta::persistence::{PersistenceError, storages::project_dir::ProjectDirStorage};
use theta::prelude::*;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Get;

#[derive(Debug, Clone, ActorArgs, Serialize, Deserialize)]
struct Counter {
    value: i64,
}

fn storage() -> (tempfile::TempDir, ProjectDirStorage) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().join("snapshots").join("nested");

    (tmp, ProjectDirStorage::new(root))
}

#[test]
fn root_persistent_spawn_waits_for_first_poll() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let root = runtime.block_on(async { RootContext::init_local() });
    let (_tmp, storage) = storage();
    let id = Uuid::new_v4();

    // Construct outside a runtime. An eager spawn would panic here.
    let spawn = root.spawn_persistent(&storage, id, Counter { value: 7 });

    runtime.block_on(async {
        let actor = spawn.await.expect("spawn actor");
        assert_eq!(actor.id(), id);
        let value = actor.send(Get).timeout_secs(2).await.expect("actor reply");
        assert_eq!(value, 7);
    });
}

#[tokio::test]
async fn project_dir_storage_creates_parent_on_write() {
    let (_tmp, storage) = storage();
    let id: ActorId = Uuid::new_v4();

    storage
        .try_write(id, postcard::to_stdvec(&Counter { value: 11 }).unwrap())
        .await
        .expect("write creates parent directory");

    let bytes = storage.try_read(id).await.expect("read snapshot");
    let snapshot: Counter = postcard::from_bytes(&bytes).expect("deserialize snapshot");

    assert_eq!(snapshot.value, 11);
}

#[tokio::test]
async fn respawn_or_falls_back_on_corrupt_snapshot() {
    let ctx = RootContext::init_local();
    let (_tmp, storage) = storage();
    let id: ActorId = Uuid::new_v4();

    storage
        .try_write(id, Vec::new())
        .await
        .expect("write corrupt snapshot");

    let actor: ActorRef<Counter> = ctx
        .respawn_or(&storage, id, || (), || Counter { value: 7 })
        .await
        .expect("fallback spawn");
    let val = actor
        .send(Get)
        .timeout(Duration::from_secs(2))
        .await
        .expect("ask value");

    assert_eq!(val, 7);
}

#[tokio::test]
async fn respawn_fails_on_corrupt_snapshot() {
    let ctx = RootContext::init_local();
    let (_tmp, storage) = storage();
    let id: ActorId = Uuid::new_v4();

    storage
        .try_write(id, Vec::new())
        .await
        .expect("write corrupt snapshot");

    let err = ctx
        .respawn::<_, Counter>(&storage, id, ())
        .await
        .expect_err("respawn should fail on corrupt snapshot");

    assert!(matches!(err, PersistenceError::DeserializeError(_)));
}

impl PersistentActor for Counter {
    type Snapshot = Self;
    type RuntimeArgs = ();
    type ActorArgs = Self;

    fn persistent_args(snap: Self::Snapshot, _rt: Self::RuntimeArgs) -> Self::ActorArgs {
        snap
    }
}

#[actor(uuid::uuid!("bbbbbbbb-cccc-4ddd-8eee-000000000001"), no_http, no_mcp)]
impl Actor for Counter {
    const _: () = async |Get: Get| -> i64 { self.value };
}
