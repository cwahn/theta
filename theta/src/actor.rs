use std::{
    fmt::Debug,
    future::{self, Future},
    panic::UnwindSafe,
};

#[cfg(feature = "remote")]
use {
    crate::remote::{base::ActorTypeId, serde::FromTaggedBytes},
    serde::{Deserialize, Serialize},
};

use crate::{
    context::Context,
    message::{Continuation, Escalation, Signal},
};

/// Define an actor's messages, state updates, behavior, and supervision.
///
/// # Usage with `#[actor]` Macro
///
/// Use `#[actor]` to generate the common parts of an implementation.
///
/// ## Behavior Specification Syntax
///
/// Use async closures in a `const _: () = {}` block to define behavior.
///
/// - `&mut self` - Reference to the actor instance (automatically provided)
/// - `ctx` - Actor context for communication and spawning (provided)
/// - Message handlers use async closure syntax with pattern destructuring
/// - Optional return types for ask/forward patterns
///
/// ### Message Handler Patterns
///
/// ```
/// # use theta::prelude::*;
/// # use serde::{Serialize, Deserialize};
/// # #[derive(Debug, Clone, ActorArgs)]
/// # struct MyActor;
/// # #[derive(Debug, Clone, Serialize, Deserialize)]
/// # struct DataMessage { data: i32 }
/// # #[derive(Debug, Clone, Serialize, Deserialize)]
/// # struct FieldMessage { field: i32 }
/// # #[derive(Debug, Clone, Serialize, Deserialize)]
/// # struct Response;
/// # #[derive(Debug, Clone, Serialize, Deserialize)]
/// # struct SimpleMessage;
/// # #[actor("12345678-1234-5678-9abc-123456789abc")]
/// # impl Actor for MyActor {
/// #     const _: () = {
/// async |_data: DataMessage| {};                                             // Fire-and-forget
/// async |FieldMessage { field }: FieldMessage| -> Response { Response };     // Request-response (ask)
/// async |_: SimpleMessage| {};                                               // Ignore message data
/// #     };
/// # }
/// ```
///
/// ## Basic Example
///
/// ```
/// use theta::prelude::*;
/// use serde::{Serialize, Deserialize};
///
/// #[derive(Debug, Clone, ActorArgs)]
/// struct Counter { value: i64 }
///
/// #[derive(Debug, Clone, Serialize, Deserialize)]
/// struct Increment(i64);
///
/// #[derive(Debug, Clone, Serialize, Deserialize)]
/// struct GetValue;
///
/// #[actor("12345678-1234-5678-9abc-123456789abc")]
/// impl Actor for Counter {
///     const _: () = {
///         // Basic message handler
///         async |Increment(amount): Increment| {
///             self.value += amount;
///         };
///
///         // Return type for ask pattern
///         async |GetValue: GetValue| -> i64 {
///             self.value
///         };
///     };
/// }
/// ```
///
/// ## Default Implementations Provided by Macro
///
/// The `#[actor]` macro automatically provides:
/// - `type View = Nil;` (unless you specify a custom type)
/// - Empty message handler block if no handlers are specified
/// - Message enum generation and dispatch logic
/// - Remote communication support when the `remote` feature is enabled
/// - A custom `View` without a `hash_code` gets one generated with `AHasher`.
///
/// ## Advanced Usage
///
/// Customize state updates and manage child actors through the context.
///
/// ```
/// use theta::prelude::*;
/// use serde::{Serialize, Deserialize};
///
/// #[derive(Debug, Clone, Hash, ActorArgs)]
/// struct Supervisor {
///     worker_count: u32,
/// }
///
/// #[derive(Debug, Clone, Serialize, Deserialize)]
/// struct SpawnWorker;
///
/// #[derive(Debug, Clone, Serialize, Deserialize)]
/// struct WorkerStats {
///     worker_count: u32,
/// }
///
/// impl From<&Supervisor> for WorkerStats {
///     fn from(supervisor: &Supervisor) -> Self {
///         WorkerStats {
///             worker_count: supervisor.worker_count,
///         }
///     }
/// }
///
/// #[actor("87654321-4321-8765-dcba-987654321fed")]
/// impl Actor for Supervisor {
///     type View = WorkerStats;
///
///     const _: () = {
///         async |SpawnWorker: SpawnWorker| {
///             self.worker_count += 1;
///         };
///     };
/// }
/// ```
///
/// ## What's Automatically Available in Message Handlers
///
/// Within each message handler closure, you have automatic access to:
/// - `&mut self` - Mutable reference to the actor state
/// - `ctx: Context<Self>` - Actor context providing:
///   - **Self-messaging**: `ctx.this.upgrade()` gets a ref to the actor itself.
///   - **Child spawning**: `ctx.spawn()` to create child actors
///   - **Actor metadata**: `ctx.id()` to get the actor's unique identifier
///   - **Lifecycle control**: `ctx.terminate()` to stop the actor
///
/// ### Key Context Usage Patterns
///
/// ```
/// # use theta::prelude::*;
/// # use serde::{Serialize, Deserialize};
/// # #[derive(Debug, Clone, ActorArgs)]
/// # struct MyActor;
/// # #[derive(Debug, Clone, Serialize, Deserialize)]
/// # struct SomeMessage;
/// # #[actor("12345678-1234-5678-9abc-123456789abc")]
/// # impl Actor for MyActor {
/// #     const _: () = {
/// #         async |SomeMessage: SomeMessage| {
/// // Send message to self (most common pattern)
/// if let Some(self_ref) = ctx.this.upgrade() {
///     let _ = self_ref.send(SomeMessage).forget();
/// }
///
/// // Get actor ID for logging/debugging
/// println!("Actor {} processing message", ctx.id());
/// #         };
/// #     };
/// # }
/// ```
///
pub trait Actor: Sized + Debug + Send + UnwindSafe + 'static {
    /// Internal remote actor ID generated by `#[actor]`; do not set manually.
    #[cfg(feature = "remote")]
    const IMPL_ID: ActorTypeId;

    /// The message type this actor can receive.
    ///
    /// # Bounds
    ///
    /// - Local-only: `Send`.
    /// - With `remote`: also `Serialize`, `Deserialize`, and `FromTaggedBytes`.
    #[cfg(not(feature = "remote"))]
    type Msg: Debug + Send;
    #[cfg(feature = "remote")]
    type Msg: Debug + Send + Serialize + for<'de> Deserialize<'de> + FromTaggedBytes;
    /// Actor state snapshots sent to monitors.
    ///
    /// # Conversion
    ///
    /// Implement `From<&Self>` to convert from the actor's current state.
    #[cfg(not(feature = "remote"))]
    type View: Debug + Send + UnwindSafe + Clone + for<'a> From<&'a Self> + 'static;
    #[cfg(feature = "remote")]
    type View: Debug
        + Send
        + UnwindSafe
        + Clone
        + for<'a> From<&'a Self>
        + Serialize
        + for<'de> Deserialize<'de>;

    /// Process incoming messages, escalating panics to the supervisor.
    ///
    /// # Implementation
    ///
    /// Let `#[actor]` generate this method instead of implementing it manually.
    ///
    /// # Arguments
    ///
    /// * `ctx` - The actor's context for communication
    /// * `msg` - The incoming message to process
    /// * `k` - Continuation for handling responses
    #[allow(unused_variables)]
    fn process_msg(
        &mut self,
        ctx: &Context<Self>,
        msg: Self::Msg,
        k: Continuation,
    ) -> impl Future<Output = ()> + Send;

    /// Handle escalations from child actors.
    ///
    /// # Default
    ///
    /// The default implementation restarts the child actor.
    ///
    /// # Arguments
    ///
    /// * `failure` - Information about the child actor failure
    ///
    /// # Return
    ///
    /// A tuple of signals: (`signal_to_child`, `signal_to_parent`)
    #[allow(unused_variables)]
    fn supervise(
        &mut self,
        failure: Escalation,
    ) -> impl Future<Output = (Signal, Option<Signal>)> + Send {
        __default_supervise(self, failure)
    }

    /// Run before restart re-initialization; the default does nothing.
    ///
    /// # Panics
    ///
    /// - Panics are logged, not escalated.
    /// - A panic can corrupt the actor's state.
    #[allow(unused_variables)]
    fn on_restart(&mut self) -> impl Future<Output = ()> + Send {
        __default_on_restart(self)
    }

    /// Clean up on termination or drop; the default does nothing.
    ///
    /// # Panics
    ///
    /// Panics are logged, not escalated.
    ///
    /// # Delivery
    ///
    /// Messages to `self` are lost because the message loop has stopped.
    ///
    /// # Arguments
    ///
    /// * `reason` - The reason for termination
    #[allow(unused_variables)]
    fn on_exit(&mut self, reason: ExitCode) -> impl Future<Output = ()> + Send {
        __default_on_exit(self, reason)
    }

    /// Generate a hash code for this actor instance.
    ///
    /// # Monitoring
    ///
    /// Monitors use this hash to detect state changes; the default is constant.
    ///
    /// ## Automatic Generation
    ///
    /// - With a custom view, `#[actor]` can generate `hash_code` with `AHasher`.
    /// - The actor must implement `Hash` for generation.
    /// - An explicit `hash_code` overrides generation.
    ///
    /// ```
    /// # use theta::prelude::*;
    /// # use serde::{Serialize, Deserialize};
    /// # #[derive(Debug, Clone, Hash, ActorArgs)]
    /// # struct MyActor { value: i32 }
    /// # #[derive(Debug, Clone, Serialize, Deserialize, Hash)]
    /// # struct MyView { value: i32 }
    /// # impl From<&MyActor> for MyView {
    /// #     fn from(a: &MyActor) -> Self { MyView { value: a.value } }
    /// # }
    /// // This will auto-generate hash_code using AHasher
    /// #[actor("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee")]
    /// impl Actor for MyActor {
    ///     type View = MyView; // Custom View type that implements Hash
    ///     // No hash_code implementation provided
    /// }
    /// ```
    ///
    /// ### Equivalent implementation
    /// ```
    /// # use theta::prelude::*;
    /// # use serde::{Serialize, Deserialize};
    /// # use std::hash::{Hash, Hasher};
    /// # use theta::__private::ahash::AHasher;
    /// # #[derive(Debug, Clone, Hash, ActorArgs)]
    /// # struct MyActor { value: i32 }
    /// # #[derive(Debug, Clone, Serialize, Deserialize, Hash)]
    /// # struct MyView { value: i32 }
    /// # impl From<&MyActor> for MyView {
    /// #     fn from(a: &MyActor) -> Self { MyView { value: a.value } }
    /// # }
    /// # #[actor("aaaaaaaa-bbbb-cccc-dddd-ffffffffffff")]
    /// # impl Actor for MyActor {
    /// #     type View = MyView;
    /// fn hash_code(&self) -> u64 {
    ///     let mut hasher = AHasher::default();
    ///     Hash::hash(&self.state_view(), &mut hasher);
    ///     hasher.finish()
    /// }
    /// # }
    /// ```
    #[allow(unused_variables)]
    fn hash_code(&self) -> u64 {
        0
    }

    /// Snapshot state for monitors, using `From<&Self>` by default.
    #[allow(unused_variables)]
    fn state_view(&self) -> Self::View {
        self.into()
    }
}

/// Trait for actor initialization arguments.
///
/// # Derive
///
/// Use `#[derive(ActorArgs)]` when a cloneable actor is its own arguments.
///
/// # Example
///
/// #[cfg(feature = "full")]
/// ```
/// use theta::prelude::*;
/// use serde::{Serialize, Deserialize};
///
/// #[derive(Debug, Clone, ActorArgs)]
/// struct MyActor {
///     name: String,
///     value: i32,
/// }
///
/// #[derive(Debug, Clone, Serialize, Deserialize)]
/// struct Increment(i32);
///
/// #[actor("12345678-1234-5678-9abc-123456789abc")]
/// impl Actor for MyActor {
///     const _: () = {
///         async |Increment(amount): Increment| {
///             self.value += amount;
///         };
///     };
/// }
/// ```
pub trait ActorArgs: Clone + Send + UnwindSafe + 'static {
    type Actor: Actor;

    /// Initialize an actor from the given arguments.
    ///
    /// # Panics
    ///
    /// Panics are caught and escalated to the supervisor.
    ///
    /// # Arguments
    ///
    /// * `ctx` - The actor's context for communication and spawning children
    /// * `args` - The initialization arguments
    fn initialize(
        ctx: Context<Self::Actor>,
        args: &Self,
    ) -> impl Future<Output = Self::Actor> + Send + UnwindSafe;
}

/// Unique identifier for each actor instance.
pub type ActorId = uuid::Uuid;

/// Reason for actor termination.
#[derive(Debug, Clone)]
pub enum ExitCode {
    /// Actor was dropped normally
    Dropped,
    /// Actor was explicitly terminated
    Terminated,
}

/// Default supervision strategy that terminates failing actors.
///
/// # Arguments
///
/// * `_actor` - The actor being supervised (unused in default implementation)
/// * `_failure` - Escalation information (unused by default)
///
/// # Return
///
/// A signal for the failing actor and an optional signal for the parent.
pub fn __default_supervise<A: Actor>(
    _actor: &mut A,
    _failure: Escalation,
) -> impl Future<Output = (Signal, Option<Signal>)> + Send {
    future::ready((Signal::Terminate, None))
}

/// Default restart handler that performs no additional actions.
///
/// # Arguments
///
/// * `_actor` - The actor being restarted (unused in default implementation)
pub fn __default_on_restart<A: Actor>(_actor: &mut A) -> impl Future<Output = ()> + Send {
    future::ready(())
}

/// Default exit handler that performs no additional actions.
///
/// # Arguments
///
/// * `_actor` - The actor exiting (unused in default implementation)
/// * `_exit_code` - The exit code (unused in default implementation)
pub fn __default_on_exit<A: Actor>(
    _actor: &mut A,
    _reason: ExitCode,
) -> impl Future<Output = ()> + Send {
    future::ready(())
}
