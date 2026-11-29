use std::time::Duration;

use serde::{Deserialize, Serialize};
use theta::prelude::{Actor, ActorArgs, RootContext, actor};
use thiserror::Error;
use tracing::info;

const SOME_ACTOR_UUID: uuid::Uuid = uuid::uuid!("96d9901f-24fc-4d82-8eb8-023153d41074");
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NoError;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorResult;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisplayResult;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NoneDisplayResult;

#[derive(Debug, Error, Serialize, Deserialize)]
#[error("a simple error")]
pub struct SimpleError;

#[actor(SOME_ACTOR_UUID)]
impl Actor for SomeActor {
    const _: () = {
        async |_: NoError| -> u64 { 42 };

        async |_: ErrorResult| -> Result<u64, SimpleError> { Err(SimpleError) };

        async |_: DisplayResult| -> Result<u64, String> {
            Err("a string error occurred".to_string())
        };

        async |_: NoneDisplayResult| -> Result<u64, ()> { Err(()) }
    };
}

#[derive(Debug, Clone, ActorArgs)]
struct SomeActor;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_env_filter("trace").init();
    tracing_log::LogTracer::init().ok();

    let ctx = RootContext::init_local();
    let actor = ctx.spawn(SomeActor);

    info!("result::Err returned from `tell` will be printed out as tracing::error");

    info!("three lines of error expected");

    let _ = actor.send(NoError).forget();
    let _ = actor.send(ErrorResult).forget();
    let _ = actor.send(DisplayResult).forget();
    let _ = actor.send(NoneDisplayResult).forget();

    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    info!("`ask` does not log error, it should be handled by caller");

    let _ = actor.send(NoError).timeout(Duration::from_secs(1)).await?;
    let _ = actor
        .send(ErrorResult)
        .timeout(Duration::from_secs(1))
        .await;
    let _ = actor
        .send(DisplayResult)
        .timeout(Duration::from_secs(1))
        .await;
    let _ = actor
        .send(NoneDisplayResult)
        .timeout(Duration::from_secs(1))
        .await;

    Ok(())
}
