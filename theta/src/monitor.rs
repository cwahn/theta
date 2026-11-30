use std::{any::Any, fmt::Debug, sync::LazyLock};

#[cfg(feature = "remote")]
use iroh::PublicKey;
use theta_flume::{Receiver, Sender, unbounded};
use uuid::Uuid;

#[cfg(feature = "remote")]
use crate::remote::{
    base::{RemoteError, parse_url},
    peer::LocalPeer,
};
use crate::{
    actor::{Actor, ActorId},
    actor_instance::Cont,
    actor_ref::{ActorHdl, ActorRef},
    base::{BindingError, Ident, MonitorError, parse_ident},
    compat,
    context::BINDINGS,
    message::Escalation,
};

pub(crate) static HDLS: LazyLock<compat::ConcurrentMap<ActorId, ActorHdl>> =
    LazyLock::new(compat::ConcurrentMap::default);

/// Actor lifecycle and processing status for monitoring and debugging.
///
/// # Lifecycle States
///
/// ## Normal Operations
/// - `Processing` - Actor is actively handling messages
/// - `Paused` - Actor is temporarily suspended
/// - `WaitingSignal` - Actor is idle, waiting for new messages
/// - `Resuming` - Actor is transitioning from paused to active state
///
/// ## Supervision States
/// - `Supervising(ActorId, Escalation)` - Actor is handling a child failure
/// - `CleanupChildren` - Actor is cleaning up terminated child references
///
/// ## Error States
/// - `Panic(Escalation)` - Actor has panicked and is updateing the error
/// - `Restarting` - Actor is being restarted after a failure
/// - `Terminating` - Actor is shutting down gracefully
///
/// # Usage in Monitoring
///
/// Status information is automatically generated during actor lifecycle events:
///
/// ```
/// # use theta::prelude::*;
/// # fn example(status: Status) {
/// match status {
///     Status::Processing => {
///         // Actor is healthy and processing messages
///     },
///     Status::Panic(escalation) => {
///         // Actor has failed, may need intervention
///         eprintln!("Actor failed: {escalation:?}");
///     },
///     Status::Supervising(child_id, escalation) => {
///         // Actor is handling child failure
///         eprintln!("Child {child_id} escalated: {escalation:?}");
///     },
///     _ => {}
/// }
/// # }
/// ```
#[derive(Debug, Clone)]
#[cfg_attr(feature = "remote", derive(serde::Serialize, serde::Deserialize))]
pub enum Status {
    Processing,
    Paused,
    WaitingSignal,
    Resuming,
    Supervising(ActorId, Escalation),
    CleanupChildren,
    Panic(Escalation),
    Restarting,
    Dropping,
    Terminating,
}

/// A state snapshot or lifecycle status sent from an actor to a monitor.
///
/// # Variants
///
/// - `State(A::View)` - Contains actor state data for debugging and metrics
/// - `Status(Status)` - Contains lifecycle and operational status information
///
/// # Usage
///
/// Actors send updates to registered monitors according to configuration.
///
/// ```no_run
/// # use theta::prelude::*;
/// # use serde::{Serialize, Deserialize};
/// # #[derive(Debug, Clone, ActorArgs)]
/// # struct MyActor;
/// # #[actor("aaaaaaaa-bbbb-cccc-dddd-666666666666")]
/// # impl Actor for MyActor {}
/// # async fn example(monitor_rx: UpdateRx<MyActor>) {
/// while let Some(update) = monitor_rx.recv().await {
///     match update {
///         Update::State(state) => {
///             // Process state data for metrics/debugging
///             println!("Actor state: {state:?}");
///         },
///         Update::Status(status) => {
///             // Handle lifecycle events
///             match status {
///                 Status::Processing => println!("Actor is healthy"),
///                 Status::Panic(escalation) => println!("Actor failed: {escalation:?}"),
///                 _ => {}
///             }
///         },
///     }
/// }
/// # }
/// ```
#[derive(Debug)]
#[cfg_attr(feature = "remote", derive(serde::Serialize, serde::Deserialize))]
pub enum Update<A: Actor> {
    State(A::View),
    Status(Status),
}

pub type UpdateTx<A> = Sender<Update<A>>;
pub type UpdateRx<A> = Receiver<Update<A>>;
pub type AnyUpdateTx = Box<dyn Any + Send>;

pub(crate) struct Monitor<A: Actor> {
    pub(crate) monitors: Vec<UpdateTx<A>>,
}

/// Subscribe to an actor by local name, actor UUID, or `iroh://` address.
///
/// # Errors
///
/// Returns an error if the target is invalid or unavailable, the subscription
/// is rejected, or the remote handshake fails.
///
/// # Panics
///
/// Panics if resolving a UUID or remote address before the local peer is initialized.
#[cfg(all(feature = "monitor", feature = "remote"))]
pub async fn monitor<A: Actor>(
    target: impl AsRef<str>,
    tx: UpdateTx<A>,
) -> Result<(), RemoteError> {
    let target = target.as_ref();

    match url::Url::parse(target) {
        Err(_) => match Uuid::try_parse(target) {
            Err(_) => monitor_local_tx::<A>(target, tx).map_err(RemoteError::MonitorError),
            Ok(actor_id) => match LocalPeer::import_public_key(&actor_id) {
                None => monitor_local_id::<A>(actor_id, tx).map_err(RemoteError::MonitorError),
                Some(key) => monitor_remote_id::<A>(actor_id, key, tx).await,
            },
        },
        Ok(url) => {
            let (ident, key) = parse_url(&url)?;

            monitor_remote::<A>(ident, key, tx).await
        }
    }
}

/// Subscribe to a local actor by bound name or actor UUID.
///
/// # Errors
///
/// Returns an error if the identifier is invalid, no matching actor is
/// registered, or its signal channel is closed.
pub fn monitor_local<A: Actor>(ident: impl AsRef<str>) -> Result<UpdateRx<A>, MonitorError> {
    let ident = parse_ident(ident.as_ref())?;
    let hdl = local_monitor_hdl::<A>(ident)?;

    monitor_local_hdl(&hdl)
}

/// Register an update sender for a local actor UUID.
///
/// # Errors
///
/// Returns an error if the UUID is not registered or the actor's signal
/// channel is closed.
pub fn monitor_local_id<A: Actor>(actor_id: ActorId, tx: UpdateTx<A>) -> Result<(), MonitorError> {
    let hdl = HDLS
        .get(&actor_id)
        .ok_or(MonitorError::BindingError(BindingError::NotFound))?;

    hdl.monitor(Box::new(tx))
        .map_err(|_| MonitorError::SigSendError)
}

/// Subscribe to the actor attached to a local signal handle.
///
/// # Errors
///
/// Returns [`MonitorError::SigSendError`] if the actor's signal channel is closed.
pub fn monitor_local_hdl<A: Actor>(hdl: &ActorHdl) -> Result<UpdateRx<A>, MonitorError> {
    let (tx, rx) = unbounded::<Update<A>>();

    hdl.monitor(Box::new(tx))
        .map_err(|_| MonitorError::SigSendError)?;

    Ok(rx)
}

/// Register an update sender for an actor on a remote peer.
///
/// # Errors
///
/// Returns an error if the peer rejects the subscription, the handshake times
/// out, or the request or response cannot be transferred or decoded.
///
/// # Panics
///
/// Panics if the local peer has not been initialized.
#[cfg(all(feature = "monitor", feature = "remote"))]
pub async fn monitor_remote<A: Actor>(
    ident: Ident,
    key: PublicKey,
    tx: UpdateTx<A>,
) -> Result<(), RemoteError> {
    let peer = LocalPeer::inst().get_or_connect_peer(key);

    peer.monitor(ident, tx).await
}

/// Register an update sender for an actor UUID on a remote peer.
///
/// # Errors
///
/// Returns an error if the peer rejects the subscription, the handshake times
/// out, or the request or response cannot be transferred or decoded.
///
/// # Panics
///
/// Panics if the local peer has not been initialized.
#[cfg(all(feature = "monitor", feature = "remote"))]
pub async fn monitor_remote_id<A: Actor>(
    actor_id: ActorId,
    key: PublicKey,
    tx: UpdateTx<A>,
) -> Result<(), RemoteError> {
    let peer = LocalPeer::inst().get_or_connect_peer(key);

    peer.monitor(*actor_id.as_bytes(), tx).await
}

#[cfg(all(feature = "monitor", feature = "remote"))]
fn monitor_local_tx<A: Actor>(ident: impl AsRef<str>, tx: UpdateTx<A>) -> Result<(), MonitorError> {
    let ident = parse_ident(ident.as_ref())?;
    let hdl = local_monitor_hdl::<A>(ident)?;

    hdl.monitor(Box::new(tx))
        .map_err(|_| MonitorError::SigSendError)
}

fn local_monitor_hdl<A: Actor>(ident: Ident) -> Result<ActorHdl, MonitorError> {
    let actor_id = Uuid::from_bytes(ident);

    if let Some(hdl) = HDLS.get(&actor_id) {
        return Ok(hdl);
    }

    let actor_id = BINDINGS
        .with(&ident, |a| {
            let Some(any) = a.as_any() else {
                return Err(BindingError::NotFound);
            };

            any.downcast::<ActorRef<A>>()
                .map(|a| a.id())
                .map_err(|_| BindingError::TypeMismatch)
        })
        .ok_or(BindingError::NotFound)??;

    HDLS.get(&actor_id)
        .ok_or(MonitorError::BindingError(BindingError::NotFound))
}

impl<A: Actor> Clone for Update<A> {
    fn clone(&self) -> Self {
        match self {
            Self::State(state) => Self::State(state.clone()),
            Self::Status(status) => Self::Status(status.clone()),
        }
    }
}

impl<A: Actor> Monitor<A> {
    pub fn add_monitor(&mut self, tx: UpdateTx<A>) {
        self.monitors.push(tx);
    }

    pub fn update(&mut self, update: &Update<A>) {
        self.monitors.retain(|t| t.send((*update).clone()).is_ok());
    }

    pub const fn is_monitor(&self) -> bool {
        !self.monitors.is_empty()
    }
}

impl<A: Actor> Default for Monitor<A> {
    fn default() -> Self {
        Self {
            monitors: Vec::new(),
        }
    }
}

impl From<&Cont> for Status {
    fn from(cont: &Cont) -> Self {
        match cont {
            Cont::Process => Self::Processing,
            Cont::Pause(_) => Self::Paused,
            Cont::WaitSignal => Self::WaitingSignal,
            Cont::Resume(_) => Self::Resuming,
            Cont::Supervise(hdl, esc) => Self::Supervising(hdl.id(), esc.clone()),
            Cont::CleanupChildren => Self::CleanupChildren,
            Cont::Panic(esc) => Self::Panic(esc.clone()),
            Cont::Restart(_) => Self::Restarting,
            Cont::Drop => Self::Dropping,
            Cont::Terminate(_) => Self::Terminating,
        }
    }
}
