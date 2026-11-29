//! # Theta: An Async Actor Framework for Rust
//!
//! Theta is an async actor framework for Rust.
//!
//! ## Key Features
//!
//! - **Async-first**: Lightweight Tokio tasks with MPMC messaging
//! - **Remote actors**: Distributed actor systems over [iroh] P2P networking
//! - **Built-in monitoring**: Monitor actor state changes and lifecycle events
//! - **Built-in persistence**: Seamless actor snapshots and recovery
//! - **Type-safe messaging**: Compile-time guarantees for message handling
//! - **Ergonomic macros**: Simplify actor definitions with `#[actor]`
//!
//! ## Quick Start
//!
//! #[cfg(feature = "full")]
//! ```rust
//! use serde::{Deserialize, Serialize};
//! use theta::prelude::*;
//!
//! // Define actor state
//! #[derive(Debug, Clone, ActorArgs)]
//! struct Counter { value: i64 }
//!
//! // Define messages
//! #[derive(Debug, Clone, Serialize, Deserialize)]
//! struct Inc(i64);
//!
//! #[derive(Debug, Clone, Serialize, Deserialize)]
//! struct GetValue;
//!
//! // Implement actor behavior
//! #[actor("96d9901f-24fc-4d82-8eb8-023153d41074")]
//! impl Actor for Counter {
//!     const _: () = {
//!         async |Inc(amount): Inc| {
//!             self.value += amount;
//!         };
//!
//!         async |_: GetValue| -> i64 {
//!             self.value
//!         };
//!     };
//! }
//!
//! #[tokio::main]
//! async fn main() -> anyhow::Result<()> {
//!     let ctx = RootContext::init_local();
//!     let counter = ctx.spawn(Counter { value: 0 });
//!
//!     counter.send(Inc(5)).forget()?; // Fire-and-forget
//!     let current = counter.send(GetValue).no_timeout().await?; // Request-response
//!     println!("Current value: {current}"); // Current value: 5
//!
//!     Ok(())
//! }
//! ```
//!
//! ## Features
//!
//! - **`macros`** (default): Enables `#[actor]` and `#[derive(ActorArgs)]`
//! - **`remote`**: Enables distributed actor systems via P2P networking
//! - **`monitor`**: Enables actor state monitoring and observation
//! - **`persistence`**: Enables actor state persistence and recovery
//!
//! [iroh]: https://iroh.computer/
extern crate self as theta;

#[macro_use]
pub(crate) mod compat;

pub mod actor;
pub mod actor_ref;
#[macro_use]
pub mod base;

pub(crate) mod actor_instance;
pub mod context;
pub mod forward_chain;
#[cfg(feature = "http")]
pub mod http;
#[cfg(feature = "mcp")]
pub mod mcp;
pub mod message;
#[cfg(feature = "monitor")]
pub mod monitor;
#[cfg(feature = "persistence")]
pub mod persistence;
#[cfg(feature = "remote")]
pub mod remote;
#[cfg(feature = "ts")]
pub mod ts;

/// Common actor types and traits for `use theta::prelude::*;`.
pub mod prelude {
    #[cfg(all(feature = "macros", feature = "persistence"))]
    pub use theta_macros::PersistentActor;
    #[cfg(all(feature = "macros", feature = "ts"))]
    pub use theta_macros::TsType;
    #[cfg(feature = "macros")]
    pub use theta_macros::{ActorArgs, actor};

    #[cfg(all(feature = "remote", feature = "monitor"))]
    pub use crate::monitor::monitor;
    #[cfg(feature = "monitor")]
    pub use crate::monitor::{
        Status, Update, UpdateRx, UpdateTx, monitor_local, monitor_local_hdl, monitor_local_id,
    };
    #[cfg(feature = "persistence")]
    pub use crate::persistence::{
        PersistentActor, PersistentContextExt, PersistentSpawnExt, PersistentStorage,
    };
    #[cfg(feature = "remote")]
    pub use crate::remote::base::{RemoteError, Tag};
    #[cfg(feature = "ts")]
    pub use crate::ts::{TsActor, TsActorRef};
    pub use crate::{
        actor::{Actor, ActorArgs, ActorId, ExitCode},
        actor_ref::{ActorRef, WeakActorRef},
        base::{Ident, Nil},
        context::{Context, RootContext},
        forward_chain::ForwardChain,
        message::{Message, Signal},
    };
}

/// Private re-exports for macro use. Do not use directly.
#[doc(hidden)]
pub mod __private {
    pub use ahash;
    #[cfg(feature = "remote")]
    pub use postcard;
    pub use serde;
    pub use tracing;
    pub use uuid;
}

#[cfg(feature = "remote")]
#[doc(hidden)]
#[macro_export]
macro_rules! __theta_if_remote {
    (@disabled $($item:item)*) => {};
    ($($item:item)*) => { $($item)* };
}

#[cfg(not(feature = "remote"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __theta_if_remote {
    (@disabled $($item:item)*) => { $($item)* };
    ($($item:item)*) => {};
}

#[cfg(feature = "persistence")]
#[doc(hidden)]
#[macro_export]
macro_rules! __theta_if_persistence {
    (@disabled $($item:item)*) => {};
    ($($item:item)*) => { $($item)* };
}

#[cfg(not(feature = "persistence"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __theta_if_persistence {
    (@disabled $($item:item)*) => { $($item)* };
    ($($item:item)*) => {};
}
