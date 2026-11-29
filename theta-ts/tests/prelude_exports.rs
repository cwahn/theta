//! Compile the original prelude names through both public paths.
macro_rules! assert_theta_exports {
    ($name:ident, $($item:ident),+ $(,)?) => {
        pub mod $name {
            pub use theta::prelude::{$($item),+};
        }

        pub mod bridge {
            pub use theta_ts::prelude::{$($item),+};
        }
    };
}

theta::__theta_if_remote! {
    pub mod remote {
        assert_theta_exports!(core, RemoteError, Tag, monitor);
    }
}

theta::__theta_if_persistence! {
    pub mod persistence {
        assert_theta_exports!(
            core, PersistentActor, PersistentContextExt, PersistentSpawnExt,
            PersistentStorage,
        );
    }
}

pub mod always {
    assert_theta_exports!(
        core,
        Actor,
        ActorArgs,
        ActorId,
        ActorRef,
        Context,
        ExitCode,
        ForwardChain,
        Ident,
        Message,
        Nil,
        RootContext,
        Signal,
        Status,
        TsActor,
        TsActorRef,
        Update,
        UpdateRx,
        UpdateTx,
        WeakActorRef,
        actor,
        monitor_local,
        monitor_local_hdl,
        monitor_local_id,
    );
}

#[test]
fn bridge_helpers_remain_available() {
    let _: fn() -> &'static theta::prelude::RootContext = theta_ts::prelude::root_ctx;
}
