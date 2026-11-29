use std::any::Any;

use futures::channel::oneshot;

use crate::{
    actor::Actor,
    actor_ref::ActorRef,
    compat,
    message::{Continuation, Message, OneShotAny},
};
#[cfg(feature = "remote")]
use crate::{
    context::RootContext,
    remote::{peer::LocalPeer, serde::ForwardInfo},
};

/// A typed forwarding destination or tuple of destinations, in execution order.
pub trait ForwardChain<Input>: Send + 'static {
    type Output: Send + 'static;

    fn build(self, chain: Vec<OneShotAny>) -> Vec<OneShotAny>;
}

impl<A, Input> ForwardChain<Input> for ActorRef<A>
where
    A: Actor,
    Input: Message<A>,
{
    type Output = <Input as Message<A>>::Return;

    fn build(self, mut chain: Vec<OneShotAny>) -> Vec<OneShotAny> {
        let (tx, rx) = oneshot::channel::<Box<dyn Any + Send>>();
        let target = self;

        compat::spawn(async move {
            let Ok(raw) = rx.await else {
                return;
            };

            #[cfg(feature = "remote")]
            let raw = match raw.downcast::<oneshot::Sender<ForwardInfo>>() {
                Ok(info_tx) => {
                    let info = ForwardInfo {
                        actor_id: target.id(),
                        tag: <Input as Message<A>>::TAG,
                    };

                    if LocalPeer::inst()
                        .get_import_public_key(&target.id())
                        .is_none()
                    {
                        RootContext::bind_impl(*target.id().as_bytes(), target.clone());
                    }

                    let _ = info_tx.send(info);

                    return;
                }
                Err(raw) => raw,
            };

            let (any_ret, next_k): (Box<dyn Any + Send>, Continuation) = {
                let Ok(bundle) = raw.downcast::<(Box<dyn Any + Send>, Continuation)>() else {
                    tracing::warn!(target = % target, "router got unexpected payload");

                    return;
                };

                *bundle
            };

            let Ok(downcast) = any_ret.downcast::<Input>() else {
                tracing::warn!(
                    target = % target, expected = std::any::type_name::< Input > (),
                    "forward chain downcast failed"
                );

                return;
            };

            if target.send_raw((*downcast).into(), next_k).is_err() {
                tracing::warn!(
                    target = % target, "forward chain target terminated, message dropped"
                );
            }
        });
        chain.push(tx);

        chain
    }
}

impl<Input, T1, T2> ForwardChain<Input> for (T1, T2)
where
    T1: ForwardChain<Input>,
    T2: ForwardChain<T1::Output>,
{
    type Output = T2::Output;

    fn build(self, chain: Vec<OneShotAny>) -> Vec<OneShotAny> {
        let (t01, t02) = self;
        let chain = t02.build(chain);

        t01.build(chain)
    }
}

impl<Input, T1, T2, T3> ForwardChain<Input> for (T1, T2, T3)
where
    T1: ForwardChain<Input>,
    T2: ForwardChain<T1::Output>,
    T3: ForwardChain<T2::Output>,
{
    type Output = T3::Output;

    fn build(self, chain: Vec<OneShotAny>) -> Vec<OneShotAny> {
        let (t01, t02, t03) = self;
        let chain = t03.build(chain);
        let chain = t02.build(chain);

        t01.build(chain)
    }
}

impl<Input, T1, T2, T3, T4> ForwardChain<Input> for (T1, T2, T3, T4)
where
    T1: ForwardChain<Input>,
    T2: ForwardChain<T1::Output>,
    T3: ForwardChain<T2::Output>,
    T4: ForwardChain<T3::Output>,
{
    type Output = T4::Output;

    fn build(self, chain: Vec<OneShotAny>) -> Vec<OneShotAny> {
        let (t01, t02, t03, t04) = self;
        let chain = t04.build(chain);
        let chain = t03.build(chain);
        let chain = t02.build(chain);

        t01.build(chain)
    }
}

impl<Input, T1, T2, T3, T4, T5> ForwardChain<Input> for (T1, T2, T3, T4, T5)
where
    T1: ForwardChain<Input>,
    T2: ForwardChain<T1::Output>,
    T3: ForwardChain<T2::Output>,
    T4: ForwardChain<T3::Output>,
    T5: ForwardChain<T4::Output>,
{
    type Output = T5::Output;

    fn build(self, chain: Vec<OneShotAny>) -> Vec<OneShotAny> {
        let (t01, t02, t03, t04, t05) = self;
        let chain = t05.build(chain);
        let chain = t04.build(chain);
        let chain = t03.build(chain);
        let chain = t02.build(chain);

        t01.build(chain)
    }
}

impl<Input, T1, T2, T3, T4, T5, T6> ForwardChain<Input> for (T1, T2, T3, T4, T5, T6)
where
    T1: ForwardChain<Input>,
    T2: ForwardChain<T1::Output>,
    T3: ForwardChain<T2::Output>,
    T4: ForwardChain<T3::Output>,
    T5: ForwardChain<T4::Output>,
    T6: ForwardChain<T5::Output>,
{
    type Output = T6::Output;

    fn build(self, chain: Vec<OneShotAny>) -> Vec<OneShotAny> {
        let (t01, t02, t03, t04, t05, t06) = self;
        let chain = t06.build(chain);
        let chain = t05.build(chain);
        let chain = t04.build(chain);
        let chain = t03.build(chain);
        let chain = t02.build(chain);

        t01.build(chain)
    }
}

impl<Input, T1, T2, T3, T4, T5, T6, T7> ForwardChain<Input> for (T1, T2, T3, T4, T5, T6, T7)
where
    T1: ForwardChain<Input>,
    T2: ForwardChain<T1::Output>,
    T3: ForwardChain<T2::Output>,
    T4: ForwardChain<T3::Output>,
    T5: ForwardChain<T4::Output>,
    T6: ForwardChain<T5::Output>,
    T7: ForwardChain<T6::Output>,
{
    type Output = T7::Output;

    fn build(self, chain: Vec<OneShotAny>) -> Vec<OneShotAny> {
        let (t01, t02, t03, t04, t05, t06, t07) = self;
        let chain = t07.build(chain);
        let chain = t06.build(chain);
        let chain = t05.build(chain);
        let chain = t04.build(chain);
        let chain = t03.build(chain);
        let chain = t02.build(chain);

        t01.build(chain)
    }
}

impl<Input, T1, T2, T3, T4, T5, T6, T7, T8> ForwardChain<Input> for (T1, T2, T3, T4, T5, T6, T7, T8)
where
    T1: ForwardChain<Input>,
    T2: ForwardChain<T1::Output>,
    T3: ForwardChain<T2::Output>,
    T4: ForwardChain<T3::Output>,
    T5: ForwardChain<T4::Output>,
    T6: ForwardChain<T5::Output>,
    T7: ForwardChain<T6::Output>,
    T8: ForwardChain<T7::Output>,
{
    type Output = T8::Output;

    fn build(self, chain: Vec<OneShotAny>) -> Vec<OneShotAny> {
        let (t01, t02, t03, t04, t05, t06, t07, t08) = self;
        let chain = t08.build(chain);
        let chain = t07.build(chain);
        let chain = t06.build(chain);
        let chain = t05.build(chain);
        let chain = t04.build(chain);
        let chain = t03.build(chain);
        let chain = t02.build(chain);

        t01.build(chain)
    }
}

impl<Input, T1, T2, T3, T4, T5, T6, T7, T8, T9> ForwardChain<Input>
    for (T1, T2, T3, T4, T5, T6, T7, T8, T9)
where
    T1: ForwardChain<Input>,
    T2: ForwardChain<T1::Output>,
    T3: ForwardChain<T2::Output>,
    T4: ForwardChain<T3::Output>,
    T5: ForwardChain<T4::Output>,
    T6: ForwardChain<T5::Output>,
    T7: ForwardChain<T6::Output>,
    T8: ForwardChain<T7::Output>,
    T9: ForwardChain<T8::Output>,
{
    type Output = T9::Output;

    fn build(self, chain: Vec<OneShotAny>) -> Vec<OneShotAny> {
        let (t01, t02, t03, t04, t05, t06, t07, t08, t09) = self;
        let chain = t09.build(chain);
        let chain = t08.build(chain);
        let chain = t07.build(chain);
        let chain = t06.build(chain);
        let chain = t05.build(chain);
        let chain = t04.build(chain);
        let chain = t03.build(chain);
        let chain = t02.build(chain);

        t01.build(chain)
    }
}
