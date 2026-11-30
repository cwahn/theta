use std::{
    any::type_name,
    fmt::Display,
    sync::{Arc, OnceLock},
    time::Duration,
};

use futures::{
    FutureExt,
    channel::oneshot,
    future::{Either, select},
};
use iroh::{
    Endpoint, PublicKey,
    endpoint::{RecvStream, SendStream},
};
use pin_utils::pin_mut;
use serde::{Deserialize, Serialize};
use theta_flume::{Receiver, unbounded_with_id};
use tracing::{debug, error, trace, warn};

use crate::{
    actor::{Actor, ActorId},
    actor_ref::{ActorRef, AnyActorRef},
    base::{BindingError, Hex, Ident},
    compat::{self, ConcurrentMap},
    context::RootContext,
    message::{Continuation, MsgPack},
    remote::{
        base::{ActorTypeId, RemoteError, Tag},
        network::{Network, NetworkError, PreparedConn, RecvFrameExt, SendFrameExt},
        serde::{ActorRefDto, ContinuationDto, ForwardEntry, MsgPackDto},
    },
};
#[cfg(feature = "monitor")]
use crate::{
    base::MonitorError,
    monitor::{HDLS, Update, UpdateTx},
};

compat_task_local! {
    pub (crate) static ScopedPeer : Peer;
}

pub(crate) static LOCAL_PEER: OnceLock<LocalPeer> = OnceLock::new();

#[derive(Debug, Clone)]
pub struct Peer(Arc<PeerInner>);

#[derive(Debug, Clone)]
pub struct LocalPeer(Arc<LocalPeerInner>);

#[derive(Debug)]
struct PeerInner {
    public_key: PublicKey,
    conn: PreparedConn,
    favored_peer: OnceLock<Peer>,
}

#[derive(Debug, Clone)]
struct AnyImport {
    peer: Peer,
    any_actor: Arc<dyn AnyActorRef>,
}

#[derive(Debug)]
struct LocalPeerInner {
    public_key: PublicKey,
    network: Network,
    peers: ConcurrentMap<PublicKey, Peer>,
    imports: ConcurrentMap<ActorId, AnyImport>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
enum InitFrame {
    Import {
        actor_id: ActorId,
    },
    Lookup {
        actor_ty_id: ActorTypeId,
        ident: Ident,
    },
    Forward {
        ident: Ident,
        tag: Tag,
        k_dto: ContinuationDto,
    },
    #[cfg(feature = "monitor")]
    Monitor {
        actor_ty_id: ActorTypeId,
        ident: Ident,
    },
}

pub(crate) async fn relay_chain(
    mut reply_bytes: Vec<u8>,
    mut chain: Vec<ForwardEntry>,
    is_ask: bool,
    origin: Peer,
    reply_to: Option<oneshot::Sender<Vec<u8>>>,
) {
    let my_pk = LocalPeer::inst().public_key();

    while let Some(head) = chain.first() {
        let local = match head.mb_public_key {
            None => true,
            Some(key) if key == my_pk => true,
            Some(_) => false,
        };

        if !local {
            break;
        }

        let head = chain.remove(0);

        let actor = match RootContext::lookup_any_local_unchecked_impl(&head.ident) {
            Ok(actor) => actor,
            Err(err) => {
                return error!(
                    ident = % Hex(&head.ident), err = %err, "relay_chain: local hop lookup failed"
                );
            }
        };

        if chain.is_empty() && !is_ask {
            if let Err(err) = actor.send_tagged_bytes(head.tag, reply_bytes, Continuation::Nil) {
                warn!(err = %err, "relay_chain: tell dispatch failed");
            }

            return;
        }

        let (continuation, orx) = Continuation::bin_reply(origin.clone());

        if let Err(err) = actor.send_tagged_bytes(head.tag, reply_bytes, continuation) {
            return warn!(err = %err, "relay_chain: local hop dispatch failed");
        }

        reply_bytes = match orx.await {
            Ok(bytes) => bytes,
            Err(_) => return warn!("relay_chain: local hop reply cancelled"),
        };
    }

    if chain.is_empty() {
        if is_ask && let Some(tx) = reply_to {
            let _ = tx.send(reply_bytes);
        }

        return;
    }

    let first_hop = chain.remove(0);
    let target_pk = first_hop
        .mb_public_key
        .expect("non-local head entry must have Some(pk)");
    let new_head = ForwardEntry {
        mb_public_key: None,
        ..first_hop
    };
    let new_tail: Vec<_> = chain
        .into_iter()
        .map(|e| reframe(e, my_pk, target_pk))
        .collect();

    let next_k_dto = match (is_ask, new_tail.is_empty()) {
        (true, true) => ContinuationDto::Reply,
        (false, true) => ContinuationDto::Nil,
        (true, false) => ContinuationDto::Forward(new_tail),
        (false, false) => ContinuationDto::ForwardForget(new_tail),
    };

    let target_peer = LocalPeer::inst().get_or_connect_peer(target_pk);

    if let Err(err) = target_peer
        .send_forward(
            new_head.ident,
            new_head.tag,
            reply_bytes,
            next_k_dto,
            is_ask,
            reply_to,
        )
        .await
    {
        warn!(err = %err, "relay_chain: send_forward failed");
    }
}

pub(crate) fn reframe(mut entry: ForwardEntry, from: PublicKey, target: PublicKey) -> ForwardEntry {
    entry.mb_public_key = match entry.mb_public_key {
        None if from != target => Some(from),
        None => None,
        Some(key) if key == target => None,
        Some(key) => Some(key),
    };

    entry
}

async fn init_import<A: Actor>(
    this: &Peer,
    actor_id: ActorId,
    msg_rx: &Receiver<MsgPack<A>>,
) -> Option<(SendStream, RecvStream, MsgPack<A>)> {
    let init_frame = InitFrame::Import { actor_id };

    let init_bytes = match postcard::to_stdvec(&init_frame) {
        Err(err) => {
            error!(
                actor = format_args!("{}({actor_id})", type_name::< A > ()), host = % this, % err,
                "failed to serialize import initial frame"
            );

            LocalPeer::inst().remove_actor(&actor_id);

            return None;
        }
        Ok(bytes) => bytes,
    };

    let Some(first_msg) = msg_rx.recv().await else {
        LocalPeer::inst().remove_actor(&actor_id);

        return None;
    };

    let (mut send_half, recv_half) = match this.0.conn.open_bi().await {
        Err(err) => {
            error!(
                actor = format_args!("{}({actor_id})", type_name::< A > ()), host = % this, % err,
                "failed to open bi-stream to import"
            );

            LocalPeer::inst().remove_actor(&actor_id);

            return None;
        }
        Ok(pair) => pair,
    };

    if let Err(err) = send_half.send_frame(init_bytes).await {
        error!(
            actor = format_args!("{}({actor_id})", type_name::< A > ()), host = % this, % err,
            "failed to send import initial frame"
        );

        LocalPeer::inst().remove_actor(&actor_id);

        return None;
    }

    Some((send_half, recv_half, first_msg))
}

async fn run_import<A: Actor>(
    peer_ref: &Peer,
    actor_id: ActorId,
    msg_rx: &Receiver<MsgPack<A>>,
    send_half: &mut SendStream,
    recv_half: &mut RecvStream,
    first_msg: MsgPack<A>,
) {
    let mut pending_first = Some(first_msg);

    loop {
        let Some((msg, continuation)) =
            recv_msg::<A>(&mut pending_first, msg_rx, send_half, peer_ref, actor_id).await
        else {
            break;
        };

        let (k_dto, bin_reply_tx) = match continuation {
            Continuation::Reply(tx) => {
                let (reply_tx, reply_rx) = oneshot::channel();

                if tx.send(Box::new(reply_rx)).is_err() {
                    continue;
                }

                (ContinuationDto::Reply, Some(reply_tx))
            }
            Continuation::Forward(mut chain) => {
                if chain.is_empty() {
                    continue;
                }

                let tx_aw = chain.remove(0);
                let entries = ScopedPeer
                    .scope(peer_ref.clone(), Continuation::walk_routers(chain))
                    .await;
                let (bin_reply_tx, bin_reply_rx) = oneshot::channel();

                if tx_aw.send(Box::new(bin_reply_rx)).is_err() {
                    continue;
                }

                let dto = if entries.is_empty() {
                    ContinuationDto::Reply
                } else {
                    ContinuationDto::Forward(entries)
                };

                (dto, Some(bin_reply_tx))
            }
            Continuation::ForwardForget(chain) => {
                if chain.is_empty() {
                    (ContinuationDto::Nil, None)
                } else {
                    let entries = ScopedPeer
                        .scope(peer_ref.clone(), Continuation::walk_routers(chain))
                        .await;

                    let dto = if entries.is_empty() {
                        ContinuationDto::Nil
                    } else {
                        ContinuationDto::ForwardForget(entries)
                    };

                    (dto, None)
                }
            }
            other => (other.into_dto(), None),
        };

        let msg_dto: MsgPackDto<A> = (msg, k_dto);

        let msg_k_bytes = match postcard::to_stdvec(&msg_dto) {
            Err(err) => {
                error!(
                    target = format_args!("{}({actor_id})", type_name::< A > ()), host = % peer_ref,
                    err = %err, "failed to serialize message for remote"
                );

                continue;
            }
            Ok(bytes) => bytes,
        };

        if let Err(err) = send_half.send_frame(msg_k_bytes).await {
            break warn!(
                target = format_args!("{}({actor_id})", type_name::< A > ()), host = % peer_ref,
                err = %err, "failed to send message to remote"
            );
        }

        if let Some(reply_tx) = bin_reply_tx
            && !handle_reply(peer_ref, actor_id, type_name::<A>(), reply_tx, recv_half).await
        {
            break;
        }
    }
}

async fn recv_msg<A: Actor>(
    pending: &mut Option<MsgPack<A>>,
    msg_rx: &Receiver<MsgPack<A>>,
    send: &SendStream,
    _this: &Peer,
    _actor: ActorId,
) -> Option<MsgPack<A>> {
    if let Some(pack) = pending.take() {
        return Some(pack);
    }

    if let Ok(pack) = msg_rx.try_recv() {
        return Some(pack);
    }

    let recv_fut = msg_rx.recv().fuse();
    let stopped = send.stopped().fuse();

    pin_mut!(recv_fut, stopped);

    match select(recv_fut, stopped).await {
        Either::Left((pack, _)) => pack,
        Either::Right((_, _)) => None,
    }
}

async fn handle_reply(
    this: &Peer,
    actor_id: ActorId,
    ty_name: &str,
    reply_tx: oneshot::Sender<(Peer, Vec<u8>)>,
    recv: &mut RecvStream,
) -> bool {
    let mut buf = Vec::new();

    if let Err(err) = recv.recv_frame_into(&mut buf).await {
        warn!(
            actor = format_args!("{ty_name}({actor_id})"), host = % this, err = %err,
            "reply read failed, stopping import"
        );

        return false;
    }

    if reply_tx.send((this.clone(), buf)).is_err() {
        trace!(
            actor = format_args!("{ty_name}({actor_id})"), host = % this,
            "reply oneshot dropped (caller cancelled)"
        );
    }

    true
}

impl Peer {
    pub(crate) fn new(key: PublicKey, conn: PreparedConn) -> Self {
        let inst = Self(Arc::new(PeerInner {
            public_key: key,
            conn,
            favored_peer: OnceLock::new(),
        }));

        inst.clone().run();

        inst
    }

    pub(crate) fn public_key(&self) -> PublicKey {
        self.0.public_key
    }

    pub(crate) async fn send_forward(
        &self,
        ident: Ident,
        tag: Tag,
        bytes: Vec<u8>,
        cont: ContinuationDto,
        is_ask: bool,
        reply_to: Option<oneshot::Sender<Vec<u8>>>,
    ) -> Result<(), RemoteError> {
        let (mut send_half, mut recv_half) = self.0.conn.open_bi().await?;

        let init_frame = InitFrame::Forward {
            ident,
            tag,
            k_dto: cont,
        };
        let init_bytes = postcard::to_stdvec(&init_frame).map_err(RemoteError::SerializeError)?;

        send_half.send_frame(init_bytes).await?;
        send_half.send_frame(bytes).await?;

        if is_ask {
            let mut reply = Vec::new();

            recv_half.recv_frame_into(&mut reply).await?;

            if let Some(tx) = reply_to {
                let _ = tx.send(reply);
            }
        }

        Ok(())
    }

    #[cfg(feature = "monitor")]
    pub(crate) async fn monitor<A: Actor>(
        &self,
        ident: Ident,
        tx: UpdateTx<A>,
    ) -> Result<(), RemoteError> {
        let (mut send_half, mut recv_half) = self.0.conn.open_bi().await?;

        let init_frame = InitFrame::Monitor {
            actor_ty_id: A::IMPL_ID,
            ident,
        };
        let init_bytes = postcard::to_stdvec(&init_frame).map_err(RemoteError::SerializeError)?;

        send_half.send_frame(init_bytes).await?;

        let mut status = [0u8; 1];

        compat::timeout(Duration::from_secs(5), recv_half.read_exact(&mut status))
            .await
            .map_err(|_| RemoteError::Timeout)?
            .map_err(|e| NetworkError::ReadExactError(Arc::new(e)))?;

        if status[0] == 0x00 {
            let mut buf = Vec::new();

            recv_half.recv_frame_into(&mut buf).await?;

            let err: MonitorError =
                postcard::from_bytes(&buf).map_err(RemoteError::DeserializeError)?;

            return Err(RemoteError::MonitorError(err));
        }

        compat::spawn({
            let this = self.clone();

            ScopedPeer.scope(this, async move {
                let mut buf = Vec::new();

                loop {
                    buf.clear();

                    if let Err(err) = recv_half.recv_frame_into(&mut buf).await {
                        break warn!(
                            actor = format_args!("{}({})", type_name::< A > (), Hex(&ident)),
                            host = % ScopedPeer.get(), err = %err, "failed to receive update frame"
                        );
                    }

                    let update = match postcard::from_bytes::<Update<A>>(&buf) {
                        Err(err) => {
                            error!(
                                actor = format_args!("{}({})", type_name::< A > (),
                                Hex(&ident)), host = % ScopedPeer.get(), err = %err,
                                "failed to deserialize update frame"
                            );

                            continue;
                        }
                        Ok(update) => update,
                    };

                    if tx.send(update).is_err() {
                        break warn!(
                            actor = format_args!("{}({})", type_name::< A > (), Hex(&ident)),
                            host = % ScopedPeer.get(), "stopped monitoring: update channel closed"
                        );
                    }
                }
            })
        });

        Ok(())
    }

    pub(crate) async fn lookup<A: Actor>(
        &self,
        ident: Ident,
    ) -> Result<Result<ActorRef<A>, BindingError>, RemoteError> {
        let (mut send_half, mut recv_half) = self.0.conn.open_bi().await?;

        let init_frame = InitFrame::Lookup {
            actor_ty_id: A::IMPL_ID,
            ident,
        };
        let init_bytes = postcard::to_stdvec(&init_frame).map_err(RemoteError::SerializeError)?;

        send_half.send_frame(init_bytes).await?;
        drop(send_half);

        let mut buf = Vec::new();

        compat::timeout(Duration::from_secs(5), recv_half.recv_frame_into(&mut buf))
            .await
            .map_err(|_| RemoteError::Timeout)??;

        let resp: Result<Vec<u8>, BindingError> =
            postcard::from_bytes(&buf).map_err(RemoteError::DeserializeError)?;

        let peer = match self.0.favored_peer.get() {
            None => self.clone(),
            Some(peer) => peer.clone(),
        };

        let bytes = match resp {
            Err(err) => return Ok(Err(err)),
            Ok(bytes) => bytes,
        };

        let dto: ActorRefDto =
            postcard::from_bytes(&bytes).map_err(RemoteError::DeserializeError)?;

        Ok(ScopedPeer.sync_scope(peer, || dto.try_into()))
    }

    fn run(self) {
        compat::spawn({
            async move {
                trace!(from = % self, "accepting bi-streams");
                loop {
                    let (tx, rx) = match self.0.conn.accept_bi().await {
                        Err(err) => {
                            break warn!(from = % self, err = %err, "failed to accept bi-stream");
                        }
                        Ok(pair) => pair,
                    };

                    Self::spawn_bi_handler(self.clone(), tx, rx);
                }

                LocalPeer::inst().remove_peer(&self);
            }
        });
    }

    fn run_unfavored(self, conn: PreparedConn) {
        compat::spawn({
            async move {
                trace!(from = % self, "accepting bi-streams (unfavored)");

                loop {
                    let (reply_tx, stream) = match conn.accept_bi().await {
                        Err(err) => {
                            break warn!(
                                from = % self, err = %err,
                                "failed to accept bi-stream on unfavored connection"
                            );
                        }
                        Ok(pair) => pair,
                    };

                    Self::spawn_bi_handler(self.clone(), reply_tx, stream);
                }
            }
        });
    }

    fn spawn_bi_handler(peer: Self, reply_tx: SendStream, in_stream: RecvStream) {
        compat::spawn(async move {
            let mut buf = Vec::new();
            let mut input = in_stream;

            let reply = reply_tx;

            match compat::timeout(Duration::from_secs(5), input.recv_frame_into(&mut buf)).await {
                Err(_) => {
                    return warn!(from = % peer, "timeout receiving initial frame on bi-stream");
                }
                Ok(Err(err)) => {
                    return warn!(
                        from = % peer, err = %err, "failed to receive initial frame on bi-stream"
                    );
                }
                Ok(Ok(())) => {}
            }

            let init_frame: InitFrame = match postcard::from_bytes(&buf) {
                Err(err) => {
                    return error!(from = % peer, err = %err, "failed to deserialize initial frame");
                }
                Ok(frame) => frame,
            };

            Self::handle_bi_init_frame(peer, init_frame, input, reply).await;
        });
    }

    async fn handle_bi_init_frame(
        peer: Self,
        frame: InitFrame,
        stream: RecvStream,
        reply_tx: SendStream,
    ) {
        match frame {
            InitFrame::Import { actor_id } => {
                Self::handle_import_frame(&peer, actor_id, stream, reply_tx);
            }
            InitFrame::Lookup {
                actor_ty_id: type_id,
                ident,
            } => {
                Self::handle_lookup_frame(peer, type_id, ident, reply_tx).await;
            }
            InitFrame::Forward { ident, tag, k_dto } => {
                Self::handle_forward_frame(peer, ident, tag, k_dto, stream, reply_tx).await;
            }
            #[cfg(feature = "monitor")]
            InitFrame::Monitor {
                actor_ty_id: type_id,
                ident,
            } => {
                Self::handle_monitor_frame(peer, type_id, ident, reply_tx).await;
            }
        }
    }

    #[cfg(feature = "monitor")]
    async fn handle_monitor_frame(
        peer: Self,
        actor_ty_id: ActorTypeId,
        ident: Ident,
        mut reply_tx: SendStream,
    ) {
        let actor = match RootContext::lookup_any_local_impl(actor_ty_id, &ident) {
            Err(err) => {
                warn!(
                    ident = % Hex(&ident), host = % peer, err = %err,
                    "failed to lookup local actor for remote monitoring request"
                );

                return Self::send_monitor_error(ident, &peer, reply_tx, MonitorError::from(err))
                    .await;
            }
            Ok(actor) => actor,
        };

        let Some(id) = actor.id() else {
            return Self::send_monitor_error(
                ident,
                &peer,
                reply_tx,
                MonitorError::BindingError(BindingError::NotFound),
            )
            .await;
        };

        let Some(hdl) = HDLS.get(&id) else {
            return Self::send_monitor_error(
                ident,
                &peer,
                reply_tx,
                MonitorError::BindingError(BindingError::NotFound),
            )
            .await;
        };

        if let Err(err) = reply_tx.write_all(&[0x01]).await {
            return warn!(
                ident = % Hex(&ident), host = % peer, err = %err, "failed to send monitoring ok status"
            );
        }

        if let Err(err) = actor.monitor_as_bytes(peer.clone(), hdl, reply_tx) {
            error!(ident = % Hex(&ident), host = % peer, err = %err, "failed to monitor as bytes");
        }
    }

    #[cfg(feature = "monitor")]
    async fn send_monitor_error(
        ident: Ident,
        peer: &Self,
        mut reply_tx: SendStream,
        cause: MonitorError,
    ) {
        if let Err(err) = reply_tx.write_all(&[0x00]).await {
            return error!(
                ident = % Hex(&ident), host = % peer, err = %err, "failed to send monitor error status"
            );
        }

        let bytes = match postcard::to_stdvec(&cause) {
            Err(err) => {
                return error!(
                    ident = % Hex(&ident), host = % peer, err = %err, "failed to serialize monitor error"
                );
            }
            Ok(bytes) => bytes,
        };

        if let Err(err) = reply_tx.send_frame(bytes).await {
            error!(
                ident = % Hex(&ident), host = % peer, err = %err, "failed to send monitor error frame"
            );
        }
    }

    fn handle_import_frame(
        peer: &Self,
        actor_id: ActorId,
        stream: RecvStream,
        reply_tx: SendStream,
    ) {
        let Ok(actor) = RootContext::lookup_any_local_unchecked_impl(actor_id.as_bytes()) else {
            return error!(
                from = % peer, actor_id = % Hex(actor_id.as_bytes()),
                "local actor to export not found"
            );
        };

        if let Err(err) = actor.spawn_export_task(peer.clone(), stream, reply_tx) {
            warn!(
                from = % peer, actor_id = % Hex(actor_id.as_bytes()), err = %err,
                "failed to spawn export task"
            );
        }
    }

    async fn handle_lookup_frame(
        peer: Self,
        actor_ty: ActorTypeId,
        ident: Ident,
        mut reply_tx: SendStream,
    ) {
        let resp = match RootContext::lookup_any_local_impl(actor_ty, &ident) {
            Err(err) => Err(err),
            Ok(actor) => ScopedPeer.sync_scope(peer.clone(), || actor.serialize()),
        };

        let bytes = match postcard::to_stdvec(&resp) {
            Err(err) => {
                return error!(
                    ident = % Hex(&ident), host = % peer, err = %err,
                    "failed to serialize lookup response"
                );
            }
            Ok(bytes) => bytes,
        };

        if let Err(err) = reply_tx.send_frame(bytes).await {
            warn!(ident = % Hex(&ident), host = % peer, err = %err, "failed to send lookup response");
        }
    }

    async fn handle_forward_frame(
        peer: Self,
        ident: Ident,
        tag: Tag,
        k_dto: ContinuationDto,
        mut in_stream: RecvStream,
        mut reply_tx: SendStream,
    ) {
        let mut msg_buf = Vec::new();

        if let Err(err) = in_stream.recv_frame_into(&mut msg_buf).await {
            return warn!(
                from = % peer, ident = % Hex(&ident), err = %err,
                "failed to receive forward message bytes"
            );
        }

        let actor = match RootContext::lookup_any_local_unchecked_impl(&ident) {
            Err(err) => {
                return error!(
                    from = % peer, ident = % Hex(&ident), err = %err,
                    "failed to lookup local actor for forwarding"
                );
            }
            Ok(actor) => actor,
        };

        let is_ask = k_dto.is_ask();

        let (final_tx, final_rx) = if is_ask {
            let (tx, rx) = oneshot::channel::<Vec<u8>>();

            (Some(tx), Some(rx))
        } else {
            (None, None)
        };

        let cont = k_dto.into_continuation(&peer, final_tx);
        let result = ScopedPeer.sync_scope(peer, || actor.send_tagged_bytes(tag, msg_buf, cont));

        if let Err(err) = result {
            return warn!(err = %err, "failed to dispatch to actor");
        }

        if let Some(rx) = final_rx
            && let Ok(bytes) = rx.await
            && let Err(err) = reply_tx.send_frame(bytes).await
        {
            warn!(err = %err, "failed to write forward reply on bi-stream");
        }
    }

    fn import<A: Actor>(&self, actor_id: ActorId) -> ActorRef<A> {
        let (msg_tx, msg_rx) = unbounded_with_id::<MsgPack<A>>(actor_id);

        compat::spawn({
            let this = self.clone();

            ScopedPeer.scope(self.clone(), async move {
                let Some((mut send, mut recv, first)) =
                    init_import::<A>(&this, actor_id, &msg_rx).await
                else {
                    return;
                };

                run_import::<A>(&this, actor_id, &msg_rx, &mut send, &mut recv, first).await;
                LocalPeer::inst().remove_actor(&actor_id);
            })
        });

        ActorRef(msg_tx)
    }
}

impl Display for Peer {
    fn fmt(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(fmt, "Peer({:p})", Arc::as_ptr(&self.0))
    }
}

impl LocalPeer {
    /// Install the process-wide local peer and start accepting connections.
    ///
    /// # Panics
    ///
    /// Panics if the local peer is already initialized, or on native targets
    /// if called outside a Tokio runtime. The background task panics if it
    /// tries to set a replacement for the same connection twice.
    pub fn init(endpoint: Endpoint) {
        let this = Self(Arc::new(LocalPeerInner::new(Network::new(endpoint))));

        compat::spawn({
            let this = this.clone();

            async move {
                trace!(public_key = % this.0.public_key, "starting local peer");

                loop {
                    let (public_key, conn) = match this.0.network.accept_and_prepare().await {
                        Err(NetworkError::PeerClosedWhileAccepting) => break,
                        Err(err) => {
                            error!(err = %err, "failed to accept conn");

                            continue;
                        }
                        Ok(pair) => pair,
                    };
                    debug!(public_key = % public_key, "accepted incoming connection");

                    match this.0.peers.entry(public_key) {
                        compat::Entry::Occupied(mut entry) => {
                            if this.0.public_key > public_key {
                                trace!(% public_key, "handling unfavored incoming connection");
                                entry.get().clone().run_unfavored(conn);

                                continue;
                            }

                            let peer = Peer::new(public_key, conn);

                            trace!(% peer, "replacing with favored");
                            let unfavored = entry.insert(peer.clone());

                            unfavored
                                .0
                                .favored_peer
                                .set(peer)
                                .expect("favored peer could be set only once here");
                            unfavored.0.conn.close(b"superseded");
                        }
                        compat::Entry::Vacant(entry) => {
                            let peer = Peer::new(public_key, conn);

                            trace!(% peer, "adding");
                            entry.insert(peer);
                        }
                    }
                }
            }
        });
        LOCAL_PEER
            .set(this)
            .expect("local peer should initialize only once");
    }

    pub(crate) fn inst() -> &'static Self {
        LOCAL_PEER.get().expect("local peer is not initialized")
    }

    #[cfg(feature = "monitor")]
    pub(crate) fn import_public_key(actor_id: &ActorId) -> Option<PublicKey> {
        LOCAL_PEER.get()?.get_import_public_key(actor_id)
    }

    pub(crate) fn public_key(&self) -> PublicKey {
        self.0.public_key
    }

    pub(crate) fn endpoint(&self) -> &Endpoint {
        &self.0.network.endpoint
    }

    pub(crate) fn get_or_connect_peer(&self, pubkey: PublicKey) -> Peer {
        match self.peer_entry(&pubkey) {
            compat::Entry::Occupied(entry) => entry.get().clone(),
            compat::Entry::Vacant(entry) => {
                let conn = self.0.network.connect_and_prepare(pubkey);
                let peer = Peer::new(pubkey, conn);

                trace!(% peer, "adding");
                entry.insert(peer.clone());

                peer
            }
        }
    }

    pub(crate) fn get_import_public_key(&self, actor_id: &ActorId) -> Option<PublicKey> {
        self.0.imports.with(actor_id, |i| i.peer.public_key())
    }

    pub(crate) fn get_or_import_actor<A: Actor>(
        &self,
        actor_id: ActorId,
        peer: impl FnOnce() -> Peer,
    ) -> Option<ActorRef<A>> {
        match self.actor_entry(&actor_id) {
            compat::Entry::Vacant(entry) => {
                let peer = peer();
                let actor = peer.import(actor_id);

                entry.insert(AnyImport {
                    peer,
                    any_actor: Arc::new(actor.clone()),
                });

                Some(actor)
            }
            compat::Entry::Occupied(entry) => {
                let any = entry.get().any_actor.clone();

                any.as_any()?.downcast::<ActorRef<A>>().ok().map(|a| *a)
            }
        }
    }

    fn peer_entry(&self, key: &PublicKey) -> compat::Entry<'_, PublicKey, Peer> {
        self.0.peers.entry(*key)
    }

    fn remove_peer(&self, peer: &Peer) {
        trace!(% peer, "removing disconnected");

        match self.peer_entry(&peer.public_key()) {
            compat::Entry::Vacant(_) => error!(% peer, "no such peer to remove"),
            compat::Entry::Occupied(entry) => {
                if !Arc::ptr_eq(&entry.get().0, &peer.0) {
                    return debug!(% peer, "skipping removal: superseded by path migration");
                }

                let peer = entry.remove();
                debug!(% peer, "removed and canceled");
            }
        }
    }

    fn actor_entry(&self, actor_id: &ActorId) -> compat::Entry<'_, ActorId, AnyImport> {
        self.0.imports.entry(*actor_id)
    }

    fn remove_actor(&self, actor_id: &ActorId) {
        trace!(actor_id = % Hex(actor_id.as_bytes()), "removing remote actor from imports");

        if self.0.imports.remove(actor_id).is_none() {
            error!(actor_id = % Hex(actor_id.as_bytes()), "no such remote actor to remove");
        }
    }
}

impl LocalPeerInner {
    fn new(net: Network) -> Self {
        Self {
            public_key: net.public_key(),
            network: net,
            peers: ConcurrentMap::default(),
            imports: ConcurrentMap::default(),
        }
    }
}

#[cfg(all(test, feature = "macros", not(wasm_browser)))]
mod tests {
    use std::{net::Ipv4Addr, time::Duration};

    use iroh::{Endpoint, endpoint::presets};
    use serde::{Deserialize, Serialize};

    use super::{ForwardEntry, InitFrame};
    use crate::{
        prelude::{Actor, ActorArgs, Message, RootContext, actor},
        remote::{
            network::{RecvFrameExt, SendFrameExt},
            serde::ContinuationDto,
        },
    };

    #[derive(Clone, Debug, ActorArgs)]
    struct Adder(u32);

    #[derive(Clone, Debug, Serialize, Deserialize)]
    pub struct Add(u32);

    #[actor("a175e179-3d4c-4a98-99a6-505f8f3248c4")]
    impl Actor for Adder {
        const _: () = async |Add(v): Add| -> Add { Add(v + self.0) };
    }

    async fn loopback_endpoint() -> Endpoint {
        Endpoint::builder(presets::Minimal)
            .alpns(vec![b"theta".to_vec()])
            .bind_addr((Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .bind()
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn forward_over_a_bi_stream_replies_after_the_last_hop() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let server = loopback_endpoint().await;
            let client = loopback_endpoint().await;
            let ctx = RootContext::init(server.clone());
            let first = ctx.spawn(Adder(2));
            let second = ctx.spawn(Adder(3));

            ctx.bind("first", first.clone()).unwrap();
            ctx.bind("second", second.clone()).unwrap();

            let conn = client.connect(server.addr(), b"theta").await.unwrap();

            let (mut tx, mut rx) = conn.open_bi().await.unwrap();

            let tag = <Add as Message<Adder>>::TAG;
            let frame = InitFrame::Forward {
                ident: crate::base::parse_ident("first").unwrap(),
                tag,
                k_dto: ContinuationDto::Forward(vec![ForwardEntry {
                    ident: crate::base::parse_ident("second").unwrap(),
                    mb_public_key: None,
                    tag,
                }]),
            };

            tx.send_frame(postcard::to_stdvec(&frame).unwrap())
                .await
                .unwrap();
            tx.send_frame(postcard::to_stdvec(&Add(5)).unwrap())
                .await
                .unwrap();
            tx.finish().unwrap();

            let mut bytes = Vec::new();

            rx.recv_frame_into(&mut bytes).await.unwrap();
            assert_eq!(postcard::from_bytes::<Add>(&bytes).unwrap().0, 10);
            ctx.terminate().await;
            client.close().await;
            server.close().await;
        })
        .await
        .expect("loopback forward should complete");
    }
}
