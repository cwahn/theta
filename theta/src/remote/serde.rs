use futures::channel::oneshot;
use iroh::PublicKey;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};
use tracing::warn;

#[cfg(all(feature = "ts", target_arch = "wasm32"))]
use crate::ts::{TsActor, TsActorRef};
use crate::{
    actor::{Actor, ActorId},
    actor_ref::ActorRef,
    base::{BindingError, Ident},
    compat,
    context::RootContext,
    message::{Continuation, OneShotAny},
    remote::{
        base::Tag,
        peer::{LocalPeer, Peer, ScopedPeer, relay_chain},
    },
};

pub trait FromTaggedBytes: Sized {
    /// Decode a message payload using its wire tag.
    ///
    /// # Errors
    ///
    /// Returns an error if the tag is unknown or the bytes do not decode as
    /// the message type associated with that tag.
    fn from(tag: Tag, bytes: &[u8]) -> Result<Self, postcard::Error>;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ForwardInfo {
    pub(crate) actor_id: ActorId,
    pub(crate) tag: Tag,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ForwardEntry {
    pub(crate) ident: Ident,
    pub(crate) mb_public_key: Option<PublicKey>,
    pub(crate) tag: Tag,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) enum ActorRefDto {
    First {
        actor_id: ActorId,
    },
    Second {
        actor_id: ActorId,
    },
    Third {
        actor_id: ActorId,
        public_key: PublicKey,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) enum ContinuationDto {
    Nil,
    Reply,
    Forward(Vec<ForwardEntry>),
    ForwardForget(Vec<ForwardEntry>),
}

pub(crate) type MsgPackDto<A> = (<A as Actor>::Msg, ContinuationDto);

fn forward_into_k(
    chain: Vec<ForwardEntry>,
    peer: &Peer,
    reply_to: Option<oneshot::Sender<Vec<u8>>>,
) -> Continuation {
    let (cont, reply_rx) = Continuation::bin_reply(peer.clone());
    let peer = peer.clone();

    compat::spawn(ScopedPeer.scope(peer.clone(), async move {
        let Ok(bytes) = reply_rx.await else {
            return warn!("forward_into_k: actor reply oneshot cancelled");
        };

        relay_chain(bytes, chain, reply_to.is_some(), peer, reply_to).await;
    }));

    cont
}

impl<A: Actor> From<&ActorRef<A>> for ActorRefDto {
    fn from(actor: &ActorRef<A>) -> Self {
        let actor_id = actor.id();

        match LocalPeer::inst().get_import_public_key(&actor_id) {
            None => {
                RootContext::bind_impl(*actor_id.as_bytes(), actor.downgrade());

                Self::Second { actor_id }
            }
            Some(key) => {
                if ScopedPeer.with(|p| p.public_key() == key) {
                    Self::First { actor_id }
                } else {
                    Self::Third {
                        public_key: key,
                        actor_id,
                    }
                }
            }
        }
    }
}

#[cfg(not(all(feature = "ts", target_arch = "wasm32")))]
impl<A: Actor> Serialize for ActorRef<A> {
    fn serialize<S>(&self, ser: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match ScopedPeer.try_get() {
            None => self.id().serialize(ser),
            Some(_) => ActorRefDto::from(self).serialize(ser),
        }
    }
}

#[cfg(all(feature = "ts", target_arch = "wasm32"))]
impl<A: Actor + TsActor> Serialize for ActorRef<A> {
    fn serialize<S>(&self, ser: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match ScopedPeer.try_get() {
            None => {
                let wasm = <A::WasmRef as TsActorRef<A>>::from_ref(self.clone());
                let js_val: wasm_bindgen::JsValue = wasm.into();

                serde_wasm_bindgen::preserve::serialize(&js_val, ser)
            }
            Some(_) => ActorRefDto::from(self).serialize(ser),
        }
    }
}

#[cfg(not(all(feature = "ts", target_arch = "wasm32")))]
impl<'de, A: Actor> Deserialize<'de> for ActorRef<A> {
    fn deserialize<D>(deser: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        match ScopedPeer.try_get() {
            None => {
                let actor_id = ActorId::deserialize(deser)?;

                Self::lookup_local_impl(actor_id.as_bytes())
                    .map_err(|e| Error::custom(format!("failed to lookup local ActorRef: {e}")))
            }
            Some(_) => ActorRefDto::deserialize(deser)?.try_into().map_err(|e| {
                Error::custom(format!(
                    "failed to construct ActorRef from ActorRefDto: {e}"
                ))
            }),
        }
    }
}

#[cfg(all(feature = "ts", target_arch = "wasm32"))]
impl<'de, A: Actor + TsActor> Deserialize<'de> for ActorRef<A> {
    fn deserialize<D>(deser: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        match ScopedPeer.try_get() {
            Some(_) => ActorRefDto::deserialize(deser)?.try_into().map_err(|e| {
                Error::custom(format!(
                    "failed to construct ActorRef from ActorRefDto: {e}"
                ))
            }),
            None => {
                let js_val: wasm_bindgen::JsValue =
                    serde_wasm_bindgen::preserve::deserialize(deser)?;
                let wasm: A::WasmRef = <A::WasmRef as TsActorRef<A>>::from_js_value(js_val)
                    .map_err(|_| Error::custom("expected actor ref wrapper"))?;

                Ok(wasm.inner_ref())
            }
        }
    }
}

impl<A: Actor> TryFrom<ActorRefDto> for ActorRef<A> {
    type Error = BindingError;

    fn try_from(dto: ActorRefDto) -> Result<Self, Self::Error> {
        match dto {
            ActorRefDto::First { actor_id } => Ok(Self::lookup_local_impl(actor_id.as_bytes())?),
            ActorRefDto::Second { actor_id } => {
                match LocalPeer::inst().get_or_import_actor::<A>(actor_id, || ScopedPeer.get()) {
                    None => Err(BindingError::DowncastError),
                    Some(actor) => Ok(actor),
                }
            }
            ActorRefDto::Third {
                public_key: key,
                actor_id,
            } => match LocalPeer::inst()
                .get_or_import_actor::<A>(actor_id, || LocalPeer::inst().get_or_connect_peer(key))
            {
                None => Err(BindingError::DowncastError),
                Some(actor) => Ok(actor),
            },
        }
    }
}

impl Continuation {
    pub(crate) fn into_dto(self) -> ContinuationDto {
        match self {
            Self::Nil => ContinuationDto::Nil,
            Self::Reply(_) => {
                panic!("Reply continuation must be handled at import site, not via into_dto")
            }
            Self::Forward(_) | Self::ForwardForget(_) => {
                panic!("Forward / ForwardForget continuations must be handled at import site")
            }
            _ => panic!("only Nil | Reply | Forward continuations are serializable"),
        }
    }

    pub(crate) async fn walk_routers(mut chain: Vec<OneShotAny>) -> Vec<ForwardEntry> {
        let mut entries = Vec::with_capacity(chain.len());

        while let Some(router_tx) = chain.pop() {
            let (info_tx, info_rx) = oneshot::channel::<ForwardInfo>();

            if router_tx.send(Box::new(info_tx)).is_err() {
                warn!("failed to request forward info");

                return entries;
            }

            let Ok(info) = info_rx.await else {
                warn!("failed to receive forward info");

                return entries;
            };

            let remote_key = match LocalPeer::inst().get_import_public_key(&info.actor_id) {
                None => Some(LocalPeer::inst().public_key()),
                Some(key) => {
                    if ScopedPeer.with(|p| p.public_key() == key) {
                        None
                    } else {
                        Some(key)
                    }
                }
            };

            entries.push(ForwardEntry {
                ident: *info.actor_id.as_bytes(),
                mb_public_key: remote_key,
                tag: info.tag,
            });
        }

        entries
    }
}

impl ContinuationDto {
    pub(crate) fn into_continuation(
        self,
        peer: &Peer,
        reply_to: Option<oneshot::Sender<Vec<u8>>>,
    ) -> Continuation {
        match self {
            Self::Nil => Continuation::Nil,
            Self::Reply => Continuation::BinReply {
                peer: peer.clone(),
                reply_tx: reply_to.expect("reply continuation requires a sender"),
            },
            Self::Forward(chain) | Self::ForwardForget(chain) => {
                forward_into_k(chain, peer, reply_to)
            }
        }
    }

    pub(crate) const fn is_ask(&self) -> bool {
        matches!(self, Self::Reply | Self::Forward(_))
    }
}
