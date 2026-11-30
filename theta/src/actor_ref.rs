use std::{
    any::{Any, type_name},
    fmt::{Debug, Display},
    future::Future,
    hash::Hash,
    marker::PhantomData,
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};

#[cfg(wasm_browser)]
use futures::future::LocalBoxFuture;
use futures::{
    channel::oneshot::{self, Canceled},
    future::BoxFuture,
};
#[cfg(feature = "remote")]
use serde::Deserialize;
use theta_flume::SendError;
use thiserror::Error;
#[cfg(all(feature = "monitor", feature = "remote"))]
use {
    crate::monitor::{Update, monitor_remote_id},
    theta_flume::unbounded_anonymous,
    tracing::level_filters::STATIC_MAX_LEVEL,
};
#[cfg(feature = "remote")]
use {
    crate::{
        prelude::RemoteError,
        remote::{
            base::{ActorTypeId, Tag, parse_url},
            network::{RecvFrameExt, SendFrameExt},
            peer::{LocalPeer, Peer, ScopedPeer, relay_chain},
            serde::{ActorRefDto, ContinuationDto, FromTaggedBytes, MsgPackDto},
        },
    },
    iroh::{
        PublicKey,
        endpoint::{RecvStream, SendStream},
    },
    tracing::{error, trace, warn},
    url::Url,
};

use crate::{
    actor::{Actor, ActorId},
    base::{BindingError, Hex, Ident, parse_ident},
    compat,
    context::BINDINGS,
    forward_chain::ForwardChain,
    message::{
        Continuation, Escalation, InternalSignal, Message, MsgPack, MsgTx, RawSignal, SigTx,
        WeakMsgTx, WeakSigTx,
    },
};
#[cfg(feature = "monitor")]
use crate::{
    base::MonitorError,
    monitor::{AnyUpdateTx, UpdateTx, monitor_local_id},
};

/// Work with actor references without knowing their concrete type.
///
/// # Uses
///
/// - Remote actor communication (serialization/deserialization)
/// - Actor monitoring and observation
/// - Dynamic actor lookup and binding
///
/// # Implementation Note
///
/// All `ActorRef<A>` types implement this trait automatically.
pub trait AnyActorRef: Debug + Send + Sync + Any {
    fn id(&self) -> Option<ActorId>;

    /// Decode and enqueue a remote message and its continuation.
    ///
    /// # Errors
    ///
    /// Returns an error if the tag is unknown, the payload cannot be decoded,
    /// or the actor's mailbox is no longer available.
    #[cfg(feature = "remote")]
    fn send_tagged_bytes(
        &self,
        tag: Tag,
        bytes: Vec<u8>,
        k: Continuation,
    ) -> Result<(), BytesSendError>;

    fn as_any(&self) -> Option<Box<dyn Any>>;

    /// Serialize the actor reference for remote lookup.
    ///
    /// # Errors
    ///
    /// Returns an error if encoding fails or a weak reference no longer resolves.
    #[cfg(feature = "remote")]
    fn serialize(&self) -> Result<Vec<u8>, BindingError>;

    /// Start serving requests for this actor on the supplied streams.
    ///
    /// # Errors
    ///
    /// Returns [`BindingError::NotFound`] if a weak reference no longer resolves.
    /// Stream failures after the task starts are handled by the task.
    #[cfg(feature = "remote")]
    fn spawn_export_task(
        &self,
        peer: Peer,
        in_stream: RecvStream,
        reply_stream: SendStream,
    ) -> Result<(), BindingError>;

    /// Send serialized actor updates on the supplied stream.
    ///
    /// # Errors
    ///
    /// Returns [`MonitorError::SigSendError`] if the monitor signal cannot be
    /// delivered or a weak reference no longer resolves.
    #[cfg(all(feature = "remote", feature = "monitor"))]
    fn monitor_as_bytes(
        &self,
        peer: Peer,
        hdl: ActorHdl,
        tx_stream: SendStream,
    ) -> Result<(), MonitorError>;

    #[cfg(feature = "remote")]
    fn ty_id(&self) -> ActorTypeId;

    #[cfg(feature = "remote")]
    fn sender_count(&self) -> usize;
}

pub trait Continuator: Send + 'static {
    fn into_continuation(self, k: Continuation) -> Continuation;
}

/// A reference to an actor that can receive messages of type `A::Msg`.
///
/// # Sending
///
/// - Fire and forget with `send(msg).forget()`.
/// - Await a reply with `send(msg).no_timeout().await`.
///
/// # Examples
///
/// ```
/// use theta::prelude::*;
/// use serde::{Serialize, Deserialize};
///
/// #[derive(Debug, Clone, ActorArgs)]
/// struct Counter { value: i32 }
///
/// #[derive(Debug, Clone, Serialize, Deserialize)]
/// struct Inc(i32);
///
/// #[actor("12345678-1234-5678-9abc-123456789abc")]
/// impl Actor for Counter {
///     const _: () = {
///         async |Inc(amount): Inc| -> i32 {
///             self.value += amount;
///             self.value
///         };
///     };
/// }
///
/// #[tokio::main]
/// async fn main() -> anyhow::Result<()> {
///     let ctx = RootContext::init_local();
///     let actor = ctx.spawn(Counter { value: 0 });
///     actor.send(Inc(5)).forget()?;
///     assert_eq!(actor.send(Inc(2)).no_timeout().await?, 7);
///     Ok(())
/// }
/// ```
///
/// # Type Parameters
///
/// * `A` - The actor type this reference points to
#[derive(Debug)]
pub struct ActorRef<A: Actor>(pub(crate) MsgTx<A>);

/// A reference that does not keep an actor alive.
///
/// # Uses
///
/// - Breaking reference cycles between parent and child actors
/// - Optional references that shouldn't prevent actor cleanup
/// - Self-references within actor contexts (`ctx.this`)
///
/// # Downgrade a strong reference
/// ```
/// # use theta::prelude::*;
/// # #[derive(Debug, Clone, ActorArgs)]
/// # struct MyActor;
/// # #[actor("12345678-1234-5678-9abc-123456789abc")]
/// # impl Actor for MyActor {}
/// # fn example(actor: ActorRef<MyActor>) {
/// let weak_actor = actor.downgrade();
/// # }
/// ```
///
/// # Try to recover a strong reference
/// ```
/// # use theta::prelude::*;
/// # use serde::{Serialize, Deserialize};
/// # #[derive(Debug, Clone, ActorArgs)]
/// # struct MyActor;
/// # #[derive(Debug, Clone, Serialize, Deserialize)]
/// # struct MyMessage;
/// # #[actor("12345678-1234-5678-9abc-123456789abc")]
/// # impl Actor for MyActor {
/// #     const _: () = {
/// #         async |MyMessage: MyMessage| {};
/// #     };
/// # }
/// # fn example(weak_actor: WeakActorRef<MyActor>) -> Result<(), Box<dyn std::error::Error>> {
/// if let Some(actor) = weak_actor.upgrade() {
///     // Actor is still alive, can send messages
///     actor.send(MyMessage).forget()?;
/// }
/// # Ok(())
/// # }
/// ```
///
/// # Type Parameters
///
/// * `A` - The actor type this reference points to
#[derive(Debug)]
pub struct WeakActorRef<A: Actor>(pub(crate) WeakMsgTx<A>);

/// A handle for sending control signals without knowing the actor type.
///
/// # Uses
///
/// - Parent-child supervision relationships
/// - Actor lifecycle management (start, stop, restart)
/// - Escalation handling and error propagation
///
/// # Signals
///
/// - `Signal::Terminate` - Gracefully stop the actor
/// - `Signal::Restart` - Restart the actor with fresh state
/// - Escalation signals for handling child actor failures
///
/// # Usage
///
/// The framework uses these internally; actor contexts also expose them.
#[derive(Debug, Clone)]
pub struct ActorHdl(pub(crate) SigTx);

/// A supervision handle that does not keep the actor alive.
#[derive(Debug, Clone)]
pub struct WeakActorHdl(pub(crate) WeakSigTx);

pub struct MsgRequest<'a, A, M>
where
    A: Actor,
    M: Send + Message<A> + 'static,
{
    target: &'a ActorRef<A>,
    msg: M,
}

pub struct SignalRequest<'a> {
    target_hdl: &'a ActorHdl,
    sig: InternalSignal,
}

pub struct Deadline<'a, R>
where
    R: IntoFuture,
{
    request: R,
    duration: Duration,
    _phantom: PhantomData<&'a ()>,
}

#[cfg(feature = "remote")]
#[derive(Debug, Error)]
pub enum BytesSendError {
    #[error(transparent)]
    DeserializeError(#[from] postcard::Error),
    #[error(transparent)]
    SendError(#[from] SendError<(Tag, Vec<u8>)>),
}

#[derive(Debug, Error)]
pub enum RequestError<T> {
    #[error(transparent)]
    Cancelled(#[from] Canceled),
    #[error(transparent)]
    SendError(#[from] SendError<T>),
    #[error("receiving on a closed channel")]
    RecvError,
    #[error("downcast failed")]
    DowncastError,
    #[cfg(feature = "remote")]
    #[error(transparent)]
    DeserializeError(#[from] postcard::Error),
    #[error("timeout")]
    Timeout,
}

pub struct Forwarded<'a, A, M, C>
where
    A: Actor,
    M: Message<A>,
    C: ForwardChain<<M as Message<A>>::Return>,
{
    target: &'a ActorRef<A>,
    msg: M,
    chain: C,
}

#[derive(Default, Debug, Clone, Copy)]
pub struct Identity;

pub struct ForwardThrough<C, Input> {
    chain: C,
    _in: PhantomData<fn(Input)>,
}

pub struct Timed<'a, A, M, Out, K = Identity>
where
    A: Actor,
    M: Message<A>,
{
    target: &'a ActorRef<A>,
    msg: M,
    duration: Duration,
    k_builder: K,
    _out: PhantomData<fn() -> Out>,
}

pub type ForwardedTimed<'a, A, M, C> = Timed<
    'a,
    A,
    M,
    <C as ForwardChain<<M as Message<A>>::Return>>::Output,
    ForwardThrough<C, <M as Message<A>>::Return>,
>;

pub struct Awaited<'a, A, M, Out, K = Identity>
where
    A: Actor,
    M: Message<A>,
{
    target: &'a ActorRef<A>,
    msg: M,
    k_builder: K,
    _out: PhantomData<fn() -> Out>,
}

pub type ForwardedAwaited<'a, A, M, C> = Awaited<
    'a,
    A,
    M,
    <C as ForwardChain<<M as Message<A>>::Return>>::Output,
    ForwardThrough<C, <M as Message<A>>::Return>,
>;

pub enum SignalAckFuture {
    Waiting(oneshot::Receiver<()>),
    Err(Option<RequestError<RawSignal>>),
}

impl<A> ActorRef<A>
where
    A: Actor,
{
    pub fn id(&self) -> ActorId {
        self.0.id()
    }

    pub fn ref_id(&self) -> usize {
        self.0.ptr_id()
    }

    pub fn ident(&self) -> Ident {
        *self.0.id().as_bytes()
    }

    pub fn is_nil(&self) -> bool {
        self.0.id().is_nil()
    }

    /// Build a fire-and-forget, awaited, or forwarded request.
    ///
    /// # Delivery
    ///
    /// Queuing starts at a terminal operation, not when the builder is created.
    pub const fn send<M>(&self, msg: M) -> MsgRequest<'_, A, M>
    where
        M: Message<A>,
    {
        MsgRequest { target: self, msg }
    }

    /// Enqueue a message enum value and its raw continuation.
    ///
    /// # Errors
    ///
    /// Returns the undelivered message and continuation if the mailbox is closed.
    pub fn send_raw(
        &self,
        msg: A::Msg,
        cont: Continuation,
    ) -> Result<(), SendError<(A::Msg, Continuation)>> {
        self.0.send((msg, cont))
    }

    pub fn downgrade(&self) -> WeakActorRef<A> {
        WeakActorRef(self.0.downgrade())
    }

    pub fn is_closed(&self) -> bool {
        self.0.is_closed()
    }

    /// Subscribe to updates from this local or imported actor.
    ///
    /// # Errors
    ///
    /// Returns an error if a local subscription cannot be registered or the
    /// remote subscription fails to start.
    ///
    /// # Panics
    ///
    /// Panics if the local peer has not been initialized.
    #[cfg(all(feature = "monitor", feature = "remote"))]
    pub async fn monitor(&self, tx: UpdateTx<A>) -> Result<(), RemoteError> {
        match LocalPeer::import_public_key(&self.id()) {
            None => self.monitor_local(tx).map_err(RemoteError::MonitorError),
            Some(key) => self.monitor_remote(key, tx).await,
        }
    }

    /// Subscribe to updates from this actor in the local runtime.
    ///
    /// # Errors
    ///
    /// Returns an error if the actor is not registered or its signal channel is closed.
    #[cfg(feature = "monitor")]
    pub fn monitor_local(&self, tx: UpdateTx<A>) -> Result<(), MonitorError> {
        monitor_local_id(self.id(), tx)
    }

    /// Subscribe to updates from this actor on the peer identified by `key`.
    ///
    /// # Errors
    ///
    /// Returns an error if the peer rejects the subscription, the handshake
    /// times out, or a network or codec error prevents the subscription.
    ///
    /// # Panics
    ///
    /// Panics if the local peer has not been initialized.
    #[cfg(all(feature = "monitor", feature = "remote"))]
    pub async fn monitor_remote(&self, key: PublicKey, tx: UpdateTx<A>) -> Result<(), RemoteError> {
        monitor_remote_id(self.id(), key, tx).await
    }

    /// Resolve a local actor name or UUID, or an `iroh://` actor address.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid address or identifier, a missing or
    /// mismatched binding, or a failed remote exchange.
    ///
    /// # Panics
    ///
    /// Panics if resolving a remote address before the local peer is initialized.
    #[cfg(feature = "remote")]
    pub async fn lookup(target: impl AsRef<str>) -> Result<Self, RemoteError> {
        let target = target.as_ref();

        match Url::parse(target) {
            Err(_) => Ok(Self::lookup_local(target)?),
            Ok(url) => {
                let (ident, key) = parse_url(&url)?;

                Ok(Self::lookup_remote_impl(ident, key).await??)
            }
        }
    }

    /// Look up an actor name or UUID on the peer identified by `key`.
    ///
    /// # Errors
    ///
    /// The outer result reports identifier parsing, transport, timeout, and
    /// codec failures. The inner result reports binding or reference-resolution
    /// failures, such as an unknown actor or a type mismatch.
    ///
    /// # Panics
    ///
    /// Panics if the local peer has not been initialized.
    #[cfg(feature = "remote")]
    pub async fn lookup_remote(
        ident: impl AsRef<str>,
        key: PublicKey,
    ) -> Result<Result<Self, BindingError>, RemoteError> {
        let ident = parse_ident(ident.as_ref())?;

        Self::lookup_remote_impl(ident, key).await
    }

    /// Look up an actor by bound name or UUID in the local runtime.
    ///
    /// # Errors
    ///
    /// Returns an error if the identifier is invalid, the binding is absent or
    /// expired, or the bound actor has a different type.
    pub fn lookup_local(ident: impl AsRef<str>) -> Result<Self, BindingError> {
        let ident = parse_ident(ident.as_ref())?;

        Self::lookup_local_impl(&ident)
    }

    #[cfg(feature = "remote")]
    pub(crate) async fn lookup_remote_impl(
        ident: Ident,
        key: PublicKey,
    ) -> Result<Result<Self, BindingError>, RemoteError> {
        let peer = LocalPeer::inst().get_or_connect_peer(key);

        peer.lookup(ident).await
    }

    pub(crate) fn lookup_local_impl(ident: &Ident) -> Result<Self, BindingError> {
        let entry = BINDINGS.get(ident).ok_or(BindingError::NotFound)?;

        let Some(any) = entry.as_any() else {
            return Err(BindingError::NotFound);
        };

        let actor = any
            .downcast_ref::<Self>()
            .ok_or(BindingError::DowncastError)?;

        Ok(actor.clone())
    }
}

impl<A> Clone for ActorRef<A>
where
    A: Actor,
{
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<A> PartialEq for ActorRef<A>
where
    A: Actor,
{
    fn eq(&self, other: &Self) -> bool {
        self.0.id() == other.0.id()
    }
}

impl<A> Eq for ActorRef<A> where A: Actor {}

impl<A> Hash for ActorRef<A>
where
    A: Actor,
{
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.id().hash(state);
    }
}

impl<A> PartialOrd for ActorRef<A>
where
    A: Actor,
{
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.0.id().cmp(&other.0.id()))
    }
}

impl<A> Display for ActorRef<A>
where
    A: Actor,
{
    fn fmt(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(fmt, "{}({})", type_name::<A>(), Hex(self.0.id().as_bytes()))
    }
}

impl<A: Actor + Any> AnyActorRef for ActorRef<A> {
    fn id(&self) -> Option<ActorId> {
        Some(self.0.id())
    }

    #[cfg(feature = "remote")]
    fn send_tagged_bytes(
        &self,
        tag: Tag,
        bytes: Vec<u8>,
        cont: Continuation,
    ) -> Result<(), BytesSendError> {
        trace!(tag, bytes = bytes.len(), target = % self, "sending tagged bytes",);
        let msg = <A::Msg as FromTaggedBytes>::from(tag, &bytes)?;

        self.send_raw(msg, cont)
            .map_err(|_| SendError((tag, bytes)))?;

        Ok(())
    }

    fn as_any(&self) -> Option<Box<dyn Any>> {
        Some(Box::new(self.clone()))
    }

    #[cfg(feature = "remote")]
    fn serialize(&self) -> Result<Vec<u8>, BindingError> {
        Ok(postcard::to_stdvec(&ActorRefDto::from(self))?)
    }

    #[cfg(feature = "remote")]
    fn spawn_export_task(
        &self,
        peer: Peer,
        mut rx_stream: RecvStream,
        mut reply_stream: SendStream,
    ) -> Result<(), BindingError> {
        compat::spawn({
            let actor = self.clone();

            ScopedPeer.scope(peer.clone(), async move {
                trace!(actor = % actor, "listening exported",);
                let mut buf = Vec::new();

                loop {
                    buf.clear();

                    if let Err(err) = rx_stream.recv_frame_into(&mut buf).await {
                        return warn!(actor = % actor, err = %err, "stopped exported",);
                    }

                    let (msg, k_dto) = match postcard::from_bytes::<MsgPackDto<A>>(&buf) {
                        Err(err) => {
                            error!(err = %err, "failed to deserialize remote message");

                            continue;
                        }
                        Ok(dto) => dto,
                    };

                    match k_dto {
                        ContinuationDto::Nil => {
                            let cont = Continuation::Nil;

                            if let Err(err) = actor.send_raw(msg, cont) {
                                break warn!(actor = % actor, err = %err, "stopped exported");
                            }
                        }
                        ContinuationDto::Reply => {
                            let (cont, reply_rx) = Continuation::bin_reply(peer.clone());

                            if let Err(err) = actor.send_raw(msg, cont) {
                                break warn!(actor = % actor, err = %err, "stopped exported");
                            }

                            let Ok(bytes) = reply_rx.await else {
                                break warn!(
                                    actor = % actor, "reply oneshot cancelled (actor dropped?)"
                                );
                            };

                            if let Err(err) = reply_stream.send_frame(bytes).await {
                                warn!(
                                    actor = % actor, err = %err,
                                    "failed to send reply on bi-stream, skipping"
                                );
                            }
                        }
                        ContinuationDto::Forward(hops) => {
                            let (cont, orx) = Continuation::bin_reply(peer.clone());

                            if let Err(err) = actor.send_raw(msg, cont) {
                                break warn!(actor = % actor, err = %err, "stopped exported");
                            }

                            let Ok(reply_bytes) = orx.await else {
                                break warn!(
                                    actor = % actor, "reply oneshot cancelled (actor dropped?)"
                                );
                            };

                            let (final_tx, final_rx) = oneshot::channel::<Vec<u8>>();
                            let relay_fut =
                                relay_chain(reply_bytes, hops, true, peer.clone(), Some(final_tx));
                            let writer = async {
                                if let Ok(bytes) = final_rx.await
                                    && let Err(err) = reply_stream.send_frame(bytes).await
                                {
                                    warn!(
                                        actor = % actor, err = %err, "failed to write forward reply"
                                    );
                                }
                            };

                            futures::join!(relay_fut, writer);
                        }
                        ContinuationDto::ForwardForget(hops) => {
                            let (cont, orx) = Continuation::bin_reply(peer.clone());

                            if let Err(err) = actor.send_raw(msg, cont) {
                                break warn!(actor = % actor, err = %err, "stopped exported");
                            }

                            let Ok(reply) = orx.await else {
                                break warn!(
                                    actor = % actor, "reply oneshot cancelled (actor dropped?)"
                                );
                            };

                            relay_chain(reply, hops, false, peer.clone(), None).await;
                        }
                    }
                }
            })
        });

        Ok(())
    }

    #[cfg(all(feature = "remote", feature = "monitor"))]
    fn monitor_as_bytes(
        &self,
        peer: Peer,
        hdl: ActorHdl,
        mut tx_stream: SendStream,
    ) -> Result<(), MonitorError> {
        let (tx, rx) = unbounded_anonymous::<Update<A>>();

        if STATIC_MAX_LEVEL < tracing::Level::WARN {
            compat::spawn(ScopedPeer.scope(peer, async move {
                loop {
                    let Some(update) = rx.recv().await else {
                        return;
                    };

                    let Ok(bytes) = postcard::to_stdvec(&update) else {
                        continue;
                    };

                    if tx_stream.send_frame(bytes).await.is_err() {
                        break;
                    }
                }
            }));
        } else {
            let (remote, actor) = (format!("{peer}"), format!("{self}"));

            compat::spawn(ScopedPeer.scope(peer, async move {
                trace!(% actor, % remote, "remote monitoring local",);

                loop {
                    let Some(update) = rx.recv().await else {
                        return warn!(
                            % actor, % remote, "remote monitoring channel closed"
                        );
                    };

                    let bytes = match postcard::to_stdvec(&update) {
                        Err(err) => {
                            warn!(
                                % actor, % remote, err = %err, "failed to serialize update"
                            );

                            continue;
                        }
                        Ok(buf) => buf,
                    };

                    if let Err(err) = tx_stream.send_frame(bytes).await {
                        break warn!(
                            % actor, % remote, err = %err, "failed to send serialized update"
                        );
                    }
                }
            }));
        }

        hdl.monitor(Box::new(tx))
            .map_err(|_| MonitorError::SigSendError)?;

        Ok(())
    }

    #[cfg(feature = "remote")]
    fn ty_id(&self) -> ActorTypeId {
        A::IMPL_ID
    }

    #[cfg(feature = "remote")]
    fn sender_count(&self) -> usize {
        self.0.sender_count()
    }
}

impl<A> WeakActorRef<A>
where
    A: Actor,
{
    pub fn ref_id(&self) -> usize {
        self.0.ptr_id()
    }

    pub fn upgrade(&self) -> Option<ActorRef<A>> {
        self.0.upgrade().map(ActorRef)
    }
}

impl<A> Clone for WeakActorRef<A>
where
    A: Actor,
{
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<A> AnyActorRef for WeakActorRef<A>
where
    A: Actor + Any,
{
    fn id(&self) -> Option<ActorId> {
        self.upgrade().map(|a| a.id())
    }

    #[cfg(feature = "remote")]
    fn send_tagged_bytes(
        &self,
        tag: Tag,
        bytes: Vec<u8>,
        cont: Continuation,
    ) -> Result<(), BytesSendError> {
        match self.upgrade() {
            None => Err(BytesSendError::SendError(SendError((tag, bytes)))),
            Some(actor) => actor.send_tagged_bytes(tag, bytes, cont),
        }
    }

    fn as_any(&self) -> Option<Box<dyn Any>> {
        match self.upgrade() {
            None => None,
            Some(actor) => actor.as_any(),
        }
    }

    #[cfg(feature = "remote")]
    fn serialize(&self) -> Result<Vec<u8>, BindingError> {
        match self.upgrade() {
            None => Err(BindingError::NotFound),
            Some(actor) => AnyActorRef::serialize(&actor),
        }
    }

    #[cfg(feature = "remote")]
    fn spawn_export_task(
        &self,
        peer: Peer,
        recv: RecvStream,
        reply: SendStream,
    ) -> Result<(), BindingError> {
        match self.upgrade() {
            None => Err(BindingError::NotFound),
            Some(actor) => actor.spawn_export_task(peer, recv, reply),
        }
    }

    #[cfg(all(feature = "remote", feature = "monitor"))]
    fn monitor_as_bytes(
        &self,
        peer: Peer,
        hdl: ActorHdl,
        send: SendStream,
    ) -> Result<(), MonitorError> {
        match self.upgrade() {
            None => Err(MonitorError::SigSendError),
            Some(actor) => actor.monitor_as_bytes(peer, hdl, send),
        }
    }

    #[cfg(feature = "remote")]
    fn ty_id(&self) -> ActorTypeId {
        A::IMPL_ID
    }

    #[cfg(feature = "remote")]
    fn sender_count(&self) -> usize {
        match self.upgrade() {
            None => 0,
            Some(actor) => actor.sender_count(),
        }
    }
}

impl ActorHdl {
    pub(crate) fn id(&self) -> ActorId {
        self.0.id()
    }

    pub(crate) fn downgrade(&self) -> WeakActorHdl {
        WeakActorHdl(self.0.downgrade())
    }

    pub(crate) fn escalate(&self, hdl: Self, esc: Escalation) -> Result<(), SendError<RawSignal>> {
        self.raw_send(RawSignal::Escalation(hdl, esc))
    }

    #[cfg(feature = "monitor")]
    pub(crate) fn monitor(&self, tx: AnyUpdateTx) -> Result<(), SendError<RawSignal>> {
        self.raw_send(RawSignal::Monitor(tx))
    }

    pub(crate) fn raw_send(&self, raw_sig: RawSignal) -> Result<(), SendError<RawSignal>> {
        self.0.send(raw_sig)
    }
}

impl PartialEq for ActorHdl {
    fn eq(&self, other: &Self) -> bool {
        self.0.same_channel(&other.0)
    }
}

impl WeakActorHdl {
    pub(crate) fn upgrade(&self) -> Option<ActorHdl> {
        Some(ActorHdl(self.0.upgrade()?))
    }
}

impl Continuator for Identity {
    #[inline]
    fn into_continuation(self, cont: Continuation) -> Continuation {
        cont
    }
}

impl<C, Input> Continuator for ForwardThrough<C, Input>
where
    C: ForwardChain<Input>,
    Input: Send + 'static,
{
    #[inline]
    fn into_continuation(self, cont: Continuation) -> Continuation {
        let tx_aw = match cont {
            Continuation::Reply(tx) => tx,
            other => unreachable!("ForwardThrough::into_continuation expects Reply, got {other:?}"),
        };

        let mut chain = self.chain.build(Vec::new());

        chain.insert(0, tx_aw);

        Continuation::Forward(chain)
    }
}

impl<'a, A, M> MsgRequest<'a, A, M>
where
    A: Actor,
    M: Message<A>,
{
    pub fn timeout(self, dur: Duration) -> Timed<'a, A, M, <M as Message<A>>::Return> {
        Timed {
            target: self.target,
            msg: self.msg,
            duration: dur,
            k_builder: Identity,
            _out: PhantomData,
        }
    }

    pub fn timeout_secs(self, secs: u64) -> Timed<'a, A, M, <M as Message<A>>::Return> {
        self.timeout(Duration::from_secs(secs))
    }

    pub fn timeout_millis(self, msec: u64) -> Timed<'a, A, M, <M as Message<A>>::Return> {
        self.timeout(Duration::from_millis(msec))
    }

    pub fn timeout_micros(self, usec: u64) -> Timed<'a, A, M, <M as Message<A>>::Return> {
        self.timeout(Duration::from_micros(usec))
    }

    pub fn no_timeout(self) -> Awaited<'a, A, M, <M as Message<A>>::Return> {
        Awaited {
            target: self.target,
            msg: self.msg,
            k_builder: Identity,
            _out: PhantomData,
        }
    }

    /// Enqueue the request without waiting for a handler result.
    ///
    /// # Errors
    ///
    /// Returns the undelivered message and continuation if the mailbox is closed.
    pub fn forget(self) -> Result<(), SendError<(A::Msg, Continuation)>> {
        self.target.send_raw(self.msg.into(), Continuation::Nil)
    }

    pub fn forward<C>(self, chain: C) -> Forwarded<'a, A, M, C>
    where
        C: ForwardChain<<M as Message<A>>::Return>,
    {
        Forwarded {
            target: self.target,
            msg: self.msg,
            chain,
        }
    }
}

impl<'a, A, M, C> Forwarded<'a, A, M, C>
where
    A: Actor,
    M: Message<A>,
    C: ForwardChain<<M as Message<A>>::Return>,
{
    pub fn timeout(self, dur: Duration) -> ForwardedTimed<'a, A, M, C> {
        Timed {
            target: self.target,
            msg: self.msg,
            duration: dur,
            k_builder: ForwardThrough {
                chain: self.chain,
                _in: PhantomData,
            },
            _out: PhantomData,
        }
    }

    pub fn timeout_secs(self, secs: u64) -> ForwardedTimed<'a, A, M, C> {
        self.timeout(Duration::from_secs(secs))
    }

    pub fn timeout_millis(self, msec: u64) -> ForwardedTimed<'a, A, M, C> {
        self.timeout(Duration::from_millis(msec))
    }

    pub fn timeout_micros(self, usec: u64) -> ForwardedTimed<'a, A, M, C> {
        self.timeout(Duration::from_micros(usec))
    }

    pub fn no_timeout(self) -> ForwardedAwaited<'a, A, M, C> {
        Awaited {
            target: self.target,
            msg: self.msg,
            k_builder: ForwardThrough {
                chain: self.chain,
                _in: PhantomData,
            },
            _out: PhantomData,
        }
    }

    /// Enqueue the request with its forwarding chain without waiting for a reply.
    ///
    /// # Errors
    ///
    /// Returns the undelivered message and continuation if the initial actor's
    /// mailbox is closed. Errors in later hops are not returned here.
    pub fn forget(self) -> Result<(), SendError<(A::Msg, Continuation)>> {
        let chain = self.chain.build(Vec::new());

        self.target
            .send_raw(self.msg.into(), Continuation::ForwardForget(chain))
    }
}

#[cfg(not(feature = "remote"))]
impl<'a, A, M, Out, K> IntoFuture for Awaited<'a, A, M, Out, K>
where
    A: Actor,
    M: Message<A>,
    Out: Send + 'static,
    K: Continuator,
{
    type Output = Result<Out, RequestError<MsgPack<A>>>;
    type IntoFuture = BoxFuture<'a, Self::Output>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            let (tx, rx) = oneshot::channel();
            let cont = self.k_builder.into_continuation(Continuation::reply(tx));

            self.target.send_raw(self.msg.into(), cont)?;

            let ret = rx.await?;

            let ret: Box<dyn Any + Send> =
                match ret.downcast::<(Box<dyn Any + Send>, Continuation)>() {
                    Ok(bundle) => bundle.0,
                    Err(raw) => raw,
                };

            match ret.downcast::<Out>() {
                Ok(val) => Ok(*val),
                Err(_) => Err(RequestError::DowncastError),
            }
        })
    }
}

#[cfg(feature = "remote")]
impl<'a, A, M, Out, K> IntoFuture for Awaited<'a, A, M, Out, K>
where
    A: Actor,
    M: Message<A>,
    Out: Send + 'static + for<'de> Deserialize<'de>,
    K: Continuator,
{
    type Output = Result<Out, RequestError<MsgPack<A>>>;
    type IntoFuture = BoxFuture<'a, Self::Output>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            let (tx, rx) = oneshot::channel();
            let cont = self.k_builder.into_continuation(Continuation::reply(tx));

            self.target.send_raw(self.msg.into(), cont)?;

            let ret = rx.await?;

            let ret: Box<dyn Any + Send> =
                match ret.downcast::<(Box<dyn Any + Send>, Continuation)>() {
                    Ok(bundle) => bundle.0,
                    Err(raw) => raw,
                };

            match ret.downcast::<Out>() {
                Ok(val) => Ok(*val),
                Err(ret) => {
                    let Ok(reply_rx) = ret.downcast::<oneshot::Receiver<(Peer, Vec<u8>)>>() else {
                        return Err(RequestError::DowncastError);
                    };

                    let (peer, bytes) = reply_rx.await?;
                    let res =
                        ScopedPeer.sync_scope(peer, || postcard::from_bytes::<Out>(&bytes))?;

                    Ok(res)
                }
            }
        })
    }
}

#[cfg(not(feature = "remote"))]
impl<'a, A, M, Out, K> IntoFuture for Timed<'a, A, M, Out, K>
where
    A: Actor,
    M: Message<A>,
    Out: Send + 'static,
    K: Continuator,
{
    type Output = Result<Out, RequestError<MsgPack<A>>>;
    type IntoFuture = BoxFuture<'a, Self::Output>;

    fn into_future(self) -> Self::IntoFuture {
        let duration = self.duration;
        let awaited = Awaited::<'a, A, M, Out, K> {
            target: self.target,
            msg: self.msg,
            k_builder: self.k_builder,
            _out: PhantomData,
        };

        Box::pin(async move {
            match compat::timeout(duration, awaited.into_future()).await {
                Ok(res) => res,
                Err(_) => Err(RequestError::Timeout),
            }
        })
    }
}

#[cfg(feature = "remote")]
impl<'a, A, M, Out, K> IntoFuture for Timed<'a, A, M, Out, K>
where
    A: Actor,
    M: Message<A>,
    Out: Send + 'static + for<'de> Deserialize<'de>,
    K: Continuator,
{
    type Output = Result<Out, RequestError<MsgPack<A>>>;
    type IntoFuture = BoxFuture<'a, Self::Output>;

    fn into_future(self) -> Self::IntoFuture {
        let duration = self.duration;
        let awaited = Awaited::<'a, A, M, Out, K> {
            target: self.target,
            msg: self.msg,
            k_builder: self.k_builder,
            _out: PhantomData,
        };

        Box::pin(async move {
            match compat::timeout(duration, awaited.into_future()).await {
                Ok(res) => res,
                Err(_) => Err(RequestError::Timeout),
            }
        })
    }
}

impl<'a> SignalRequest<'a> {
    pub const fn timeout(self, dur: Duration) -> Deadline<'a, Self> {
        Deadline {
            request: self,
            duration: dur,
            _phantom: PhantomData,
        }
    }
}

impl Future for SignalAckFuture {
    type Output = Result<(), RequestError<RawSignal>>;

    fn poll(self: Pin<&mut Self>, ctx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();

        match this {
            Self::Waiting(rx) => match Pin::new(rx).poll(ctx) {
                Poll::Ready(Ok(())) => Poll::Ready(Ok(())),
                Poll::Ready(Err(err)) => Poll::Ready(Err(RequestError::Cancelled(err))),
                Poll::Pending => Poll::Pending,
            },
            Self::Err(err) => Poll::Ready(Err(err
                .take()
                .expect("SignalAckFuture polled after completion"))),
        }
    }
}

impl IntoFuture for SignalRequest<'_> {
    type Output = Result<(), RequestError<RawSignal>>;
    type IntoFuture = SignalAckFuture;

    fn into_future(self) -> Self::IntoFuture {
        let (tx, rx) = oneshot::channel();

        match self.target_hdl.raw_send(self.sig.into_raw(Some(tx))) {
            Ok(()) => SignalAckFuture::Waiting(rx),
            Err(err) => SignalAckFuture::Err(Some(err.into())),
        }
    }
}

#[cfg(not(wasm_browser))]
impl<'a, R, T, S> IntoFuture for Deadline<'a, R>
where
    R: 'a + IntoFuture<Output = Result<T, RequestError<S>>> + Send,
    R::IntoFuture: Send,
{
    type Output = Result<T, RequestError<S>>;
    type IntoFuture = BoxFuture<'a, Self::Output>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            match compat::timeout(self.duration, self.request.into_future()).await {
                Err(_) => Err(RequestError::Timeout),
                Ok(res) => res,
            }
        })
    }
}

#[cfg(wasm_browser)]
impl<'a, R, T, S> IntoFuture for Deadline<'a, R>
where
    R: 'a + IntoFuture<Output = Result<T, RequestError<S>>>,
{
    type Output = Result<T, RequestError<S>>;
    type IntoFuture = LocalBoxFuture<'a, Self::Output>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            match compat::timeout(self.duration, self.request.into_future()).await {
                Err(_) => Err(RequestError::Timeout),
                Ok(res) => res,
            }
        })
    }
}
