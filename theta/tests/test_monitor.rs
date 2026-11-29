#![cfg(all(feature = "macros", feature = "monitor"))]
use std::time::Duration;

use serde::{Deserialize, Serialize};
use theta::prelude::*;
use theta_flume::unbounded;
#[cfg(feature = "remote")]
use uuid::{Uuid, uuid};

#[cfg(feature = "remote")]
const COUNTER_UUID: Uuid = uuid!("aaaaaaaa-bbbb-4ccc-8ddd-000000000001");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Inc(i64);

#[derive(Debug, Clone, ActorArgs, Serialize, Deserialize)]
struct Counter {
    value: i64,
}

fn rt() -> RootContext {
    RootContext::init_local()
}

fn drain<A: Actor>(recv: &UpdateRx<A>) {
    while recv.try_recv().is_ok() {}
}

#[tokio::test]
/// Drain initial `add_tx` snapshots before sending the state-changing message.
async fn test_two_monitors_both_receive_state_updates() {
    let ctx = rt();
    let counter = ctx.spawn(Counter { value: 0 });
    let (tx1, rx1) = unbounded::<Update<Counter>>();
    let (tx2, rx2) = unbounded::<Update<Counter>>();

    monitor_local_id(counter.id(), tx1).unwrap();
    monitor_local_id(counter.id(), tx2).unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    drain(&rx1);
    drain(&rx2);
    counter.send(Inc(42)).forget().unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;

    let update1 = rx1.try_recv().expect("rx1 should receive state update");
    let update2 = rx2.try_recv().expect("rx2 should receive state update");

    match (update1, update2) {
        (Update::State(first), Update::State(second)) => {
            assert_eq!(first.value, 42, "rx1 value");
            assert_eq!(second.value, 42, "rx2 value");
        }
        (first, second) => {
            panic!("both monitors should receive State updates, got {first:?} and {second:?}")
        }
    }
}

#[tokio::test]
async fn test_monitor_local_resolves_bound_name() {
    let ctx = rt();
    let counter = ctx.spawn(Counter { value: 5 });

    ctx.bind("monitor_counter", counter.clone()).unwrap();

    let rx = monitor_local::<Counter>("monitor_counter").unwrap();

    tokio::time::sleep(Duration::from_millis(100)).await;

    let update = rx.try_recv().expect("monitor should receive initial state");

    match update {
        Update::State(state) => assert_eq!(state.value, 5),
        other @ Update::Status(_) => panic!("expected initial State update, got {other:?}"),
    }
}

#[actor(COUNTER_UUID, no_http, no_mcp)]
impl Actor for Counter {
    const _: () = async |i: Inc| {
        self.value += i.0;
    };

    type View = Self;

    fn hash_code(&self) -> u64 {
        self.value.cast_unsigned()
    }
}
