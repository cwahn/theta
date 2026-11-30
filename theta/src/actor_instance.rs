use std::{
    any::type_name,
    fmt::Display,
    panic::AssertUnwindSafe,
    sync::{Arc, Mutex},
};

use futures::{
    FutureExt,
    channel::oneshot,
    future::{Either, select},
};
use pin_utils::pin_mut;
use tracing::error;

#[cfg(feature = "monitor")]
use crate::monitor::{AnyUpdateTx, Monitor, Update, UpdateTx};
use crate::{
    actor::{Actor, ActorArgs, ExitCode},
    actor_ref::{ActorHdl, WeakActorRef},
    base::panic_msg,
    context::Context,
    message::{Continuation, Escalation, InternalSignal, MsgRx, RawSignal, SigAck, SigRx},
};

const DROP_HDL_COUNT: usize = if cfg!(feature = "monitor") { 2 } else { 1 };

/// Configuration and runtime resources for an actor instance.
pub struct ActorConfig<A: Actor, Args: ActorArgs<Actor = A>> {
    pub(crate) ctx: Context<A>,
    pub(crate) parent_hdl: ActorHdl,
    pub(crate) sig_rx: SigRx,
    pub(crate) msg_rx: MsgRx<A>,
    #[cfg(feature = "monitor")]
    pub(crate) monitor: Monitor<A>,
    pub(crate) args: Args,
    pub(crate) restart_ack: Option<SigAck>,
}

/// Actor state container with configuration and hash.
pub struct ActorState<A: Actor, Args: ActorArgs<Actor = A>> {
    state: A,
    #[cfg(feature = "monitor")]
    hash: u64,
    config: ActorConfig<A, Args>,
}

/// Execution continuation states for actor processing.
pub enum Cont {
    Process,
    Pause(Option<SigAck>),
    WaitSignal,
    Resume(Option<SigAck>),
    Supervise(ActorHdl, Escalation),
    CleanupChildren,
    Panic(Escalation),
    Restart(Option<SigAck>),
    Drop,
    Terminate(Option<SigAck>),
}

/// Active actor instance with its execution continuation.
pub struct ActorInst<A: Actor, Args: ActorArgs<Actor = A>> {
    cont: Cont,
    state: ActorState<A, Args>,
}

/// Actor lifecycle states for runtime management.
pub enum Lifecycle<A: Actor, Args: ActorArgs<Actor = A>> {
    Running(ActorInst<A, Args>),
    Restarting(ActorConfig<A, Args>),
    Exit,
}

impl<A, Args> ActorConfig<A, Args>
where
    A: Actor,
    Args: ActorArgs<Actor = A>,
{
    pub(crate) fn new(
        this: WeakActorRef<A>,
        parent: ActorHdl,
        this_hdl: ActorHdl,
        sig_rx: SigRx,
        msg_rx: MsgRx<A>,
        args: Args,
    ) -> Self {
        let children = Arc::new(Mutex::new(Vec::new()));
        let ctx = Context {
            this,
            this_hdl,
            child_hdls: children,
        };
        let ack = None;
        #[cfg(feature = "monitor")]
        let monitor = Monitor::default();

        Self {
            ctx,
            parent_hdl: parent,
            sig_rx,
            msg_rx,
            #[cfg(feature = "monitor")]
            monitor,
            args,
            restart_ack: ack,
        }
    }

    pub(crate) async fn exec(self) {
        let mut next = Some(self);

        while let Some(config) = next {
            next = config.exec_impl().await;
        }
    }

    async fn exec_impl(self) -> Option<Self> {
        let mb_inst = self.init_instance().await;

        let inst = match mb_inst {
            Err((config, esc)) => {
                let _ = config.parent_hdl.escalate(config.ctx.this_hdl.clone(), esc);

                return config.wait_signal().await;
            }
            Ok(inst) => inst,
        };

        let mut life = Lifecycle::Running(inst);

        loop {
            match life {
                Lifecycle::Running(inst) => {
                    life = inst.run().await;
                }
                Lifecycle::Restarting(config) => return Some(config),
                Lifecycle::Exit => return None,
            }
        }
    }

    async fn init_instance(self) -> Result<ActorInst<A, Args>, (Self, Escalation)> {
        Ok(ActorInst {
            cont: Cont::Process,
            state: ActorState::init(self).await?,
        })
    }

    async fn wait_signal(mut self) -> Option<Self> {
        let sig = self.sig_rx.recv().await?;

        match sig {
            RawSignal::Restart(ack) => {
                self.restart_ack = ack;

                Some(self)
            }
            RawSignal::Terminate(Some(ack))
            | RawSignal::Pause(Some(ack))
            | RawSignal::Resume(Some(ack)) => {
                let _ = ack.send(());

                None
            }
            _ => None,
        }
    }

    fn ctx_cfg(&self) -> (Context<A>, &Args) {
        (self.ctx.clone(), &self.args)
    }
}

impl<A, Args> ActorInst<A, Args>
where
    A: Actor,
    Args: ActorArgs<Actor = A>,
{
    async fn run(mut self) -> Lifecycle<A, Args> {
        loop {
            #[cfg(feature = "monitor")]
            if self.state.config.monitor.is_monitor() {
                self.state
                    .config
                    .monitor
                    .update(&Update::Status((&self.cont).into()));
            }

            self.cont = match self.cont {
                Cont::Process => self.state.process().await,
                Cont::Pause(ack) => self.state.pause(ack).await,
                Cont::WaitSignal => self.state.wait_signal().await,
                Cont::Resume(ack) => self.state.resume(ack).await,
                Cont::Supervise(hdl, esc) => self.state.supervise(hdl, esc).await,
                Cont::CleanupChildren => self.state.cleanup_children(),
                Cont::Panic(esc) => self.state.escalate(esc).await,
                Cont::Restart(ack) => return self.state.restart(ack).await,
                Cont::Drop => return self.state.drop().await,
                Cont::Terminate(ack) => return self.state.terminate(ack).await,
            };
        }
    }
}

impl<A, Args> ActorState<A, Args>
where
    A: Actor,
    Args: ActorArgs<Actor = A>,
{
    async fn init(
        mut config: ActorConfig<A, Args>,
    ) -> Result<Self, (ActorConfig<A, Args>, Escalation)> {
        let (ctx, cfg) = config.ctx_cfg();
        let init_res = Args::initialize(ctx, cfg).catch_unwind().await;

        if let Some(ack) = config.restart_ack.take() {
            let _ = ack.send(());
        }

        let state = match init_res {
            Err(err) => {
                config.ctx.child_hdls.clear_poison();

                return Err((config, Escalation::Initialize(panic_msg(err))));
            }
            Ok(state) => state,
        };

        #[cfg(feature = "monitor")]
        let hash = state.hash_code();

        Ok(Self {
            state,
            #[cfg(feature = "monitor")]
            hash,
            config,
        })
    }

    async fn process(&mut self) -> Cont {
        enum Recv<S, M> {
            Sig(S),
            Msg(Option<M>),
        }

        loop {
            let recv = match self.config.sig_rx.try_recv() {
                Err(_) => {
                    let sig_fut = self.config.sig_rx.recv();
                    let msg_fut = self.config.msg_rx.recv();

                    pin_mut!(sig_fut);
                    pin_mut!(msg_fut);

                    match select(sig_fut, msg_fut).await {
                        Either::Left((Some(sig), _)) => Recv::Sig(sig),
                        Either::Left((None, _)) => return Cont::Drop,
                        Either::Right((mb_msg_k, _)) => Recv::Msg(mb_msg_k),
                    }
                }
                Ok(sig) => Recv::Sig(sig),
            };

            match recv {
                Recv::Sig(sig) => match self.process_sig(sig) {
                    None => {}
                    Some(cont) => return cont,
                },
                Recv::Msg(None) => {
                    if self.config.sig_rx.sender_count() <= DROP_HDL_COUNT {
                        return Cont::Drop;
                    }

                    return Cont::WaitSignal;
                }
                Recv::Msg(Some(msg_k)) => {
                    if let Some(cont) = self.process_msg(msg_k).await {
                        return cont;
                    }
                }
            }
        }
    }

    #[cfg(feature = "monitor")]
    fn add_monitor(&mut self, any_tx: AnyUpdateTx) {
        let Ok(tx) = any_tx.downcast::<UpdateTx<A>>() else {
            return error!(actor = % self, "received invalid monitor");
        };

        if let Err(err) = tx.send(Update::State(self.state.state_view())) {
            return error!(actor = % self, % err, "failed to send initial state update");
        }

        self.config.monitor.add_monitor(*tx);
    }

    async fn pause(&mut self, ack: Option<SigAck>) -> Cont {
        self.signal_children(InternalSignal::Pause, ack).await;

        Cont::WaitSignal
    }

    async fn wait_signal(&mut self) -> Cont {
        loop {
            let Some(sig) = self.config.sig_rx.recv().await else {
                return Cont::Drop;
            };

            match self.process_sig(sig) {
                None => {}
                Some(cont) => return cont,
            }
        }
    }

    async fn resume(&mut self, ack: Option<SigAck>) -> Cont {
        self.signal_children(InternalSignal::Resume, ack).await;

        Cont::Process
    }

    async fn supervise(&mut self, child_hdl: ActorHdl, escalation: Escalation) -> Cont {
        let res = AssertUnwindSafe(self.state.supervise(escalation))
            .catch_unwind()
            .await;

        match res {
            Err(err) => {
                self.config.ctx.child_hdls.clear_poison();

                return Cont::Panic(Escalation::Supervise(panic_msg(err)));
            }
            Ok((one, rest)) => {
                let acks: Vec<_> = {
                    let mut hdls = self.config.ctx.child_hdls.lock().unwrap();
                    let mut acks = Vec::with_capacity(hdls.len());

                    hdls.retain(|weak| match weak.upgrade() {
                        Some(hdl) => {
                            let sig: InternalSignal = if hdl == child_hdl {
                                one.into()
                            } else if let Some(r) = rest {
                                r.into()
                            } else {
                                return true;
                            };

                            let (tx, rx) = oneshot::channel();

                            if hdl.raw_send(sig.into_raw(Some(tx))).is_ok() {
                                acks.push(rx);
                            }

                            true
                        }
                        None => false,
                    });

                    acks
                };

                for ack in acks {
                    let _ = ack.await;
                }
            }
        }

        Cont::Process
    }

    fn cleanup_children(&self) -> Cont {
        self.config
            .ctx
            .child_hdls
            .lock()
            .unwrap()
            .retain(|hdl| match hdl.upgrade() {
                None => false,
                Some(hdl) => hdl.0.sender_count() > 0,
            });

        Cont::Process
    }

    async fn escalate(&mut self, err: Escalation) -> Cont {
        self.signal_children(InternalSignal::Pause, None).await;

        let res = self
            .config
            .parent_hdl
            .escalate(self.config.ctx.this_hdl.clone(), err);

        if res.is_err() {
            return Cont::Terminate(None);
        }

        Cont::WaitSignal
    }

    async fn restart(mut self, ack: Option<SigAck>) -> Lifecycle<A, Args> {
        self.config.restart_ack = ack;
        self.signal_children(InternalSignal::Terminate, None).await;

        let res = AssertUnwindSafe(A::on_restart(&mut self.state))
            .catch_unwind()
            .await;

        if let Err(err) = res {
            self.config.ctx.child_hdls.clear_poison();

            error!(actor = % self, err = panic_msg(err), "paniced on restart");
        }

        Lifecycle::Restarting(self.config)
    }

    async fn drop(&mut self) -> Lifecycle<A, Args> {
        for sig in self.config.sig_rx.drain() {
            match sig {
                RawSignal::Pause(ack)
                | RawSignal::Resume(ack)
                | RawSignal::Restart(ack)
                | RawSignal::Terminate(ack) => {
                    if let Some(ack) = ack {
                        let _ = ack.send(());
                    }
                }
                sig => {
                    error!(actor = % self, sig = ? sig, "received unexpected signal while dropping");
                }
            }
        }

        let res = AssertUnwindSafe(A::on_exit(&mut self.state, ExitCode::Dropped))
            .catch_unwind()
            .await;

        if let Err(err) = res {
            self.config.ctx.child_hdls.clear_poison();

            error!(actor = % self, err = panic_msg(err), "paniced on exit");
        }

        let _ = self.config.parent_hdl.raw_send(RawSignal::ChildDropped);

        Lifecycle::Exit
    }

    async fn terminate(&mut self, ack: Option<SigAck>) -> Lifecycle<A, Args> {
        self.signal_children(InternalSignal::Terminate, None).await;

        let res = AssertUnwindSafe(A::on_exit(&mut self.state, ExitCode::Terminated))
            .catch_unwind()
            .await;

        if let Err(err) = res {
            self.config.ctx.child_hdls.clear_poison();

            error!(actor = % self, err = panic_msg(err), "paniced on exit");
        }

        if let Some(ack) = ack {
            let _ = ack.send(());
        }

        Lifecycle::Exit
    }

    fn process_sig(&mut self, sig: RawSignal) -> Option<Cont> {
        match sig {
            #[cfg(feature = "monitor")]
            RawSignal::Monitor(upd) => {
                self.add_monitor(upd);

                None
            }
            RawSignal::Escalation(hdl, esc) => Some(Cont::Supervise(hdl, esc)),
            RawSignal::ChildDropped => Some(Cont::CleanupChildren),
            RawSignal::Pause(ack) => Some(Cont::Pause(ack)),
            RawSignal::Resume(ack) => Some(Cont::Resume(ack)),
            RawSignal::Restart(ack) => Some(Cont::Restart(ack)),
            RawSignal::Terminate(ack) => Some(Cont::Terminate(ack)),
        }
    }

    async fn process_msg(&mut self, (msg, cont): (A::Msg, Continuation)) -> Option<Cont> {
        let res = AssertUnwindSafe(self.state.process_msg(&self.config.ctx, msg, cont))
            .catch_unwind()
            .await;

        if let Err(err) = res {
            self.config.ctx.child_hdls.clear_poison();

            return Some(Cont::Panic(Escalation::ProcessMsg(panic_msg(err))));
        }

        #[cfg(feature = "monitor")]
        if self.config.monitor.is_monitor() {
            let new_hash = self.state.hash_code();

            if new_hash != self.hash {
                let update = Update::State(self.state.state_view());

                self.config.monitor.update(&update);
            }

            self.hash = new_hash;
        }

        None
    }

    #[allow(clippy::needless_pass_by_ref_mut)]
    async fn signal_children(&mut self, sig: InternalSignal, ack: Option<SigAck>) {
        let acks: Vec<_> = {
            let mut hdls = self.config.ctx.child_hdls.lock().unwrap();
            let mut acks = Vec::with_capacity(hdls.len());

            hdls.retain(|weak| match weak.upgrade() {
                Some(hdl) => {
                    let (tx, rx) = oneshot::channel();

                    if hdl.raw_send(sig.into_raw(Some(tx))).is_ok() {
                        acks.push(rx);
                    }

                    true
                }
                None => false,
            });

            acks
        };

        for ack in acks {
            let _ = ack.await;
        }

        if let Some(ack) = ack {
            let _ = ack.send(());
        }
    }
}

impl<A, Arg> Display for ActorState<A, Arg>
where
    A: Actor,
    Arg: ActorArgs<Actor = A>,
{
    fn fmt(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            fmt,
            "{}({})",
            type_name::<A>(),
            self.config.ctx.this_hdl.id()
        )
    }
}
