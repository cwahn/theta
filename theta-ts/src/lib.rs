//! Theta runtime initialization and binding re-exports for wasm-bindgen.
use std::sync::OnceLock;

#[cfg(feature = "remote")]
use iroh::{Endpoint, endpoint::presets::N0};
use theta::context::RootContext;
/// Re-export from theta — these traits are defined in `theta::ts`.
pub use theta::ts::{TsActor, TsActorRef};
#[cfg(feature = "remote")]
use wasm_bindgen::JsError;
use wasm_bindgen::prelude::wasm_bindgen;

#[cfg(doctest)]
mod prelude_absence;

static ROOT_CTX: OnceLock<RootContext> = OnceLock::new();

/// Prelude re-exports for use by generated WASM bindings.
///
/// # Features
///
/// Optional exports follow the resolved features of `theta`.
pub mod prelude {
    pub use ::wasm_bindgen::{
        self,
        prelude::{
            __wasm_bindgen_class_marker, Closure, JsCast, JsError, JsValue, ScopedClosure,
            UnwrapThrowExt, Upcast, wasm_bindgen,
        },
    };
    pub use futures;
    pub use js_sys;
    pub use serde;
    pub use serde_wasm_bindgen;
    pub use theta::prelude::{
        Actor, ActorArgs, ActorId, ActorRef, Context, ExitCode, ForwardChain, Ident, Message, Nil,
        RootContext, Signal, Status, TsActor, TsActorRef, Update, UpdateRx, UpdateTx, WeakActorRef,
        actor, monitor_local, monitor_local_hdl, monitor_local_id,
    };
    pub use theta_flume;
    pub use wasm_bindgen_futures;

    pub use crate::root_ctx;

    theta::__theta_if_remote! {
        pub use theta::prelude::{RemoteError, Tag, monitor};
    }

    theta::__theta_if_persistence! {
        pub use theta::prelude::{
            PersistentActor, PersistentContextExt, PersistentSpawnExt, PersistentStorage,
        };
    }
}

/// Initialize the local-only runtime before spawning actors from JS.
///
/// # Panics
///
/// Panics if called more than once (runtime already initialized).
#[wasm_bindgen(js_name = "initThetaLocal")]
pub fn init_theta_local() {
    let ctx = RootContext::init_local();

    ROOT_CTX
        .set(ctx)
        .expect("Theta runtime already initialized");
}

/// Initialize the runtime with iroh and return the endpoint's public key.
///
/// # Errors
///
/// Returns `JsError` if the endpoint cannot bind or the bridge was already
/// initialized through its local-only initializer.
///
/// # Panics
///
/// Panics if a local peer has already been installed, including after a
/// previous successful call to this function.
#[cfg(feature = "remote")]
#[wasm_bindgen(js_name = "initThetaRemote")]
pub async fn init_theta_remote() -> Result<String, JsError> {
    let endpoint = Endpoint::builder(N0)
        .alpns(vec![b"theta".to_vec()])
        .bind()
        .await
        .map_err(|e| JsError::new(&format!("endpoint bind failed: {e}")))?;
    let ctx = RootContext::init(endpoint);
    let pub_key = ctx.public_key().to_string();

    ROOT_CTX
        .set(ctx)
        .map_err(|_| JsError::new("Theta runtime already initialized"))?;

    Ok(pub_key)
}

/// Get the public key of the initialized peer.
///
/// # Errors
///
/// Returns `JsError` if the runtime has not been initialized.
///
/// # Panics
///
/// Panics if the bridge was initialized locally and no remote peer is installed.
#[cfg(feature = "remote")]
#[wasm_bindgen(js_name = "publicKey")]
pub fn public_key() -> Result<String, JsError> {
    let ctx = ROOT_CTX
        .get()
        .ok_or_else(|| JsError::new("Theta runtime not initialized"))?;

    Ok(ctx.public_key().to_string())
}

/// Get the global root context.
///
/// # Panics
/// Panics if `initTheta` / `initThetaRemote` has not been called.
pub fn root_ctx() -> &'static RootContext {
    ROOT_CTX
        .get()
        .expect("Theta runtime not initialized — call initTheta() or initThetaRemote() first")
}
