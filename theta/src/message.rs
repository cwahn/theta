#[cfg(not(feature = "remote"))]
use std::panic::UnwindSafe;
use std::{any::Any, fmt::Debug, future::Future};

use futures::channel::oneshot;
use theta_flume::{Receiver, Sender, WeakSender};
#[cfg(feature = "remote")]
use {
    crate::remote::{
        base::Tag,
        peer::{Peer, ScopedPeer},
    },
    serde::{Deserialize, Serialize},
};

#[cfg(feature = "monitor")]
use crate::monitor::AnyUpdateTx;
use crate::{actor::Actor, actor_ref::ActorHdl, context::Context};

pub trait Message<A: Actor>: Debug + Send + Into<A::Msg> + 'static {
    #[cfg(feature = "remote")]
    const TAG: Tag;

    #[cfg(not(feature = "remote"))]
    type Return: Send + UnwindSafe + 'static;
    #[cfg(feature = "remote")]
    type Return: Debug + Send + Sync + Serialize + for<'de> Deserialize<'de> + 'static;

    fn process(
        state: &mut A,
        ctx: &Context<A>,
        msg: Self,
    ) -> impl Future<Output = Self::Return> + Send;

    fn process_to_any(
        state: &mut A,
        ctx: &Context<A>,
        msg: Self,
    ) -> impl Future<Output = Box<dyn Any + Send>> + Send {
        async move { Box::new(Self::process(state, ctx, msg).await) as Box<dyn Any + Send> }
    }

    /// Process a message and encode the reply for the supplied peer.
    ///
    /// # Errors
    ///
    /// Returns the serialization error if the handler's reply cannot be encoded.
    #[cfg(feature = "remote")]
    fn process_to_bytes(
        state: &mut A,
        ctx: &Context<A>,
        peer: Peer,
        msg: Self,
    ) -> impl Future<Output = Result<Vec<u8>, postcard::Error>> + Send {
        async move {
            let ret = Self::process(state, ctx, msg).await;

            ScopedPeer.sync_scope(peer, || postcard::to_stdvec(&ret))
        }
    }
}

pub type OneShotAny = oneshot::Sender<Box<dyn Any + Send>>;
pub type OneShotBytes = oneshot::Sender<Vec<u8>>;

#[derive(Debug)]
pub enum Continuation {
    Nil,
    Reply(OneShotAny),
    Forward(Vec<OneShotAny>),
    ForwardForget(Vec<OneShotAny>),
    #[cfg(feature = "remote")]
    BinReply {
        peer: Peer,
        reply_tx: oneshot::Sender<Vec<u8>>,
    },
    #[cfg(feature = "remote")]
    LocalBinForward {
        peer: Peer,
        tx: OneShotBytes,
    },
    #[cfg(feature = "remote")]
    RemoteBinForward {
        peer: Peer,
        tx: OneShotBytes,
    },
}

pub type MsgPack<A> = (<A as Actor>::Msg, Continuation);
pub type MsgTx<A> = Sender<MsgPack<A>>;
pub type WeakMsgTx<A> = WeakSender<MsgPack<A>>;
pub type MsgRx<A> = Receiver<MsgPack<A>>;

#[derive(Debug, Clone, Copy)]
pub enum Signal {
    Restart,
    Terminate,
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "remote", derive(Serialize, Deserialize))]
pub enum Escalation {
    Initialize(String),
    ProcessMsg(String),
    Supervise(String),
}

pub type SigAck = oneshot::Sender<()>;

pub enum RawSignal {
    #[cfg(feature = "monitor")]
    Monitor(AnyUpdateTx),
    Escalation(ActorHdl, Escalation),
    ChildDropped,
    Pause(Option<SigAck>),
    Resume(Option<SigAck>),
    Restart(Option<SigAck>),
    Terminate(Option<SigAck>),
}

pub type SigTx = Sender<RawSignal>;
pub type WeakSigTx = WeakSender<RawSignal>;
pub type SigRx = Receiver<RawSignal>;

#[derive(Debug, Clone, Copy)]
pub enum InternalSignal {
    Pause,
    Resume,
    Restart,
    Terminate,
}

impl std::fmt::Debug for RawSignal {
    fn fmt(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Escalation(hdl, esc) => {
                fmt.debug_tuple("Escalation").field(hdl).field(esc).finish()
            }
            Self::ChildDropped => write!(fmt, "ChildDropped"),
            Self::Pause(ack) => fmt.debug_tuple("Pause").field(ack).finish(),
            Self::Resume(ack) => fmt.debug_tuple("Resume").field(ack).finish(),
            Self::Restart(ack) => fmt.debug_tuple("Restart").field(ack).finish(),
            Self::Terminate(ack) => fmt.debug_tuple("Terminate").field(ack).finish(),
            #[cfg(feature = "monitor")]
            Self::Monitor(_) => write!(fmt, "Monitor"),
        }
    }
}

impl InternalSignal {
    pub const fn into_raw(self, ack: Option<SigAck>) -> RawSignal {
        match self {
            Self::Pause => RawSignal::Pause(ack),
            Self::Resume => RawSignal::Resume(ack),
            Self::Restart => RawSignal::Restart(ack),
            Self::Terminate => RawSignal::Terminate(ack),
        }
    }
}

impl From<Signal> for InternalSignal {
    fn from(signal: Signal) -> Self {
        match signal {
            Signal::Restart => Self::Restart,
            Signal::Terminate => Self::Terminate,
        }
    }
}

impl Continuation {
    pub const fn reply(tx: OneShotAny) -> Self {
        Self::Reply(tx)
    }

    #[cfg(feature = "remote")]
    pub(crate) fn bin_reply(peer: Peer) -> (Self, oneshot::Receiver<Vec<u8>>) {
        let (reply_tx, reply_rx) = oneshot::channel();

        (Self::BinReply { peer, reply_tx }, reply_rx)
    }
}
