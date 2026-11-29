#![cfg(feature = "macros")]

use std::time::Duration;

use serde::{Deserialize, Serialize};
use theta::prelude::*;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct StopSelf;

#[derive(Debug, Clone, ActorArgs, Serialize, Deserialize)]
struct SelfStopping;

#[tokio::test]
async fn context_terminate_from_actor_handler_does_not_deadlock() {
    let ctx = RootContext::init_local();
    let actor = ctx.spawn(SelfStopping);
    let val = actor
        .send(StopSelf)
        .timeout(Duration::from_secs(2))
        .await
        .expect("self-termination request should complete");

    assert_eq!(val, 7);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(actor.is_closed());
}

#[actor(uuid::uuid!("cccccccc-dddd-4eee-8fff-000000000001"), no_http, no_mcp)]
impl Actor for SelfStopping {
    const _: () = async |self::StopSelf: StopSelf| -> i64 {
        ctx.terminate();

        7
    };
}
