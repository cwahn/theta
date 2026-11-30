use std::{any::type_name, fmt::Debug, future::Future};

use futures::future::lazy;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tracing::{debug, warn};

use crate::{
    actor::{Actor, ActorArgs, ActorId},
    actor_ref::ActorRef,
    context::{Context, RootContext, spawn_with_id_impl},
};

/// Read and write actor snapshots through a storage backend.
pub trait PersistentStorage: Send + Sync {
    /// Try to read a snapshot for the given actor ID.
    ///
    /// # Errors
    ///
    /// Returns a backend error if the snapshot is absent or cannot be read.
    fn try_read(&self, id: ActorId) -> impl Future<Output = Result<Vec<u8>, anyhow::Error>> + Send;

    /// Try to write a snapshot for the given actor ID.
    ///
    /// # Errors
    ///
    /// Returns a backend error if the snapshot cannot be stored.
    fn try_write(
        &self,
        id: ActorId,
        bytes: Vec<u8>,
    ) -> impl Future<Output = Result<(), anyhow::Error>> + Send;
}

/// Save actor state as a snapshot and recover an actor from it.
///
/// # Example
///
/// ```
/// use theta::prelude::*;
/// use serde::{Serialize, Deserialize};
///
/// #[derive(Debug, Clone, Serialize, Deserialize, ActorArgs, PersistentActor)]
/// struct Counter {
///     value: i64,
/// }
///
/// #[derive(Debug, Clone, Serialize, Deserialize)]
/// struct Increment(i64);
///
/// // The derive implements PersistentActor
/// // with Snapshot = Counter, RuntimeArgs = (), ActorArgs = Counter
/// #[actor("12345678-1234-5678-9abc-123456789abc")]
/// impl Actor for Counter {
///     const _: () = {
///         async |Increment(amount): Increment| {
///             self.value += amount;
///         };
///     };
/// }
/// ```
pub trait PersistentActor: Actor {
    /// The snapshot type that captures this actor's persistable state.
    ///
    /// # Bounds
    ///
    /// - Be serializable (`Serialize` + `Deserialize`)
    /// - Convert from the actor state (`From<&Self>`)
    /// - Be usable as actor initialization arguments (`ActorArgs<Actor = Self>`)
    type Snapshot: Debug
        + Clone
        + Send
        + Sync
        + Serialize
        + for<'a> Deserialize<'a>
        + for<'a> From<&'a Self>;
    /// Arguments passed to `persistent_args`; the derive uses `()`.
    type RuntimeArgs: Debug + Send;
    /// Actor arguments type used to initialize the actor.
    ///
    /// # Derive
    ///
    /// - The default is the actor itself.
    /// - `#[theta(snapshot = Type)]` uses `Type` if it implements `ActorArgs`.
    type ActorArgs: ActorArgs<Actor = Self>;

    /// Combine a snapshot and runtime arguments to create actor arguments.
    ///
    /// # Derive
    ///
    /// Returns the snapshot unchanged because the runtime arguments are `()`.
    fn persistent_args(
        snapshot: Self::Snapshot,
        runtime_args: Self::RuntimeArgs,
    ) -> Self::ActorArgs;
}

/// Extension trait for spawning persistent actors.
pub trait PersistentSpawnExt {
    /// Spawn a persistent actor from the supplied arguments without reading storage.
    /// Use [`Self::respawn`] or [`Self::respawn_or`] to restore a snapshot.
    ///
    /// # Warnings
    ///
    /// - Do not spawn multiple actors with the same ID.
    /// - For automatic snapshots, add saving logic to `ActorArgs::initialize`.
    ///
    /// # Arguments
    ///
    /// * `storage` - The storage backend to use for persistence
    /// * `actor_id` - Unique ID for this actor instance (used as storage key)
    /// * `args` - Initialization arguments
    ///
    /// # Errors
    ///
    /// Implementations may report a persistence failure. The built-in contexts
    /// do not access storage or return an error in this operation.
    ///
    /// # Panics
    ///
    /// The built-in contexts panic on a poisoned child-handle lock or if no
    /// Tokio runtime is active on native targets.
    fn spawn_persistent<S, Args>(
        &self,
        storage: &S,
        actor_id: ActorId,
        args: Args,
    ) -> impl Future<Output = Result<ActorRef<Args::Actor>, PersistenceError>> + Send
    where
        S: PersistentStorage,
        Args: ActorArgs,
        <Args as ActorArgs>::Actor: PersistentActor;

    /// - Spawn at most one actor with this ID; duplicates may fail later.
    /// - In `ActorArgs::initialize`, call the context's `save_snapshot`.
    ///
    /// # Errors
    ///
    /// Returns an error if storage cannot read the snapshot or the saved bytes
    /// cannot be decoded as the actor's snapshot type.
    fn respawn<S, B>(
        &self,
        storage: &S,
        actor_id: ActorId,
        runtime_args: B::RuntimeArgs,
    ) -> impl Future<Output = Result<ActorRef<B>, PersistenceError>> + Send
    where
        S: PersistentStorage,
        B: Actor + PersistentActor;

    /// - Spawn at most one actor with this ID; duplicates may fail later.
    /// - In `ActorArgs::initialize`, call the context's `save_snapshot`.
    ///
    /// # Errors
    ///
    /// Returns any error from spawning the actor. The built-in contexts use
    /// the default arguments instead of returning snapshot read or decode errors.
    fn respawn_or<S, Args>(
        &self,
        storage: &S,
        actor_id: ActorId,
        runtime_args: impl FnOnce() -> <<Args as ActorArgs>::Actor as PersistentActor>::RuntimeArgs
        + Send,
        default_args: impl FnOnce() -> Args + Send,
    ) -> impl Future<Output = Result<ActorRef<Args::Actor>, PersistenceError>> + Send
    where
        S: PersistentStorage,
        Args: ActorArgs,
        <Args as ActorArgs>::Actor: PersistentActor;
}

/// Extension trait for manually saving actor snapshots to storage.
pub trait PersistentContextExt<A>
where
    A: Actor + PersistentActor,
{
    /// Save state for an actor with a known ID to avoid orphaned snapshots.
    ///
    /// # Errors
    ///
    /// Returns an error if the snapshot cannot be serialized or written to storage.
    fn save_snapshot<S: PersistentStorage>(
        &self,
        storage: &S,
        state: &A,
    ) -> impl Future<Output = anyhow::Result<()>> + Send;
}

/// Errors that can occur during persistence operations.
#[derive(Debug, Error)]
pub enum PersistenceError {
    #[error(transparent)]
    IoError(#[from] anyhow::Error),
    #[error(transparent)]
    SerializeError(postcard::Error),
    #[error(transparent)]
    DeserializeError(postcard::Error),
}

impl<A> PersistentSpawnExt for Context<A>
where
    A: Actor,
{
    fn spawn_persistent<S, Args>(
        &self,
        _storage: &S,
        actor_id: ActorId,
        args: Args,
    ) -> impl Future<Output = Result<ActorRef<Args::Actor>, PersistenceError>> + Send
    where
        S: PersistentStorage,
        Args: ActorArgs,
        <Args as ActorArgs>::Actor: PersistentActor,
    {
        // Like an async fn, do not spawn or register the actor until first poll.
        lazy(move |_| {
            let (hdl, actor) = spawn_with_id_impl(actor_id, &self.this_hdl, args);
            self.child_hdls.lock().unwrap().push(hdl.downgrade());
            Ok(actor)
        })
    }

    async fn respawn<S, B>(
        &self,
        storage: &S,
        actor_id: ActorId,
        runtime: B::RuntimeArgs,
    ) -> Result<ActorRef<B>, PersistenceError>
    where
        S: PersistentStorage,
        B: Actor + PersistentActor,
    {
        let bytes = storage.try_read(actor_id).await?;
        let snapshot: B::Snapshot =
            postcard::from_bytes(&bytes).map_err(PersistenceError::DeserializeError)?;
        let args = B::persistent_args(snapshot, runtime);
        let actor = self.spawn_persistent(storage, actor_id, args).await?;

        Ok(actor)
    }

    async fn respawn_or<S, Args>(
        &self,
        storage: &S,
        actor_id: ActorId,
        runtime: impl FnOnce() -> <<Args as ActorArgs>::Actor as PersistentActor>::RuntimeArgs + Send,
        defaults: impl FnOnce() -> Args + Send,
    ) -> Result<ActorRef<Args::Actor>, PersistenceError>
    where
        S: PersistentStorage,
        Args: ActorArgs,
        <Args as ActorArgs>::Actor: PersistentActor,
    {
        let bytes = match storage.try_read(actor_id).await {
            Err(err) => {
                debug!(
                    actor = format_args!("{}({actor_id})", type_name::<< Args as ActorArgs >::Actor
                    > ()), % err, "failed to read snapshot"
                );

                return self.spawn_persistent(storage, actor_id, defaults()).await;
            }
            Ok(bytes) => bytes,
        };

        let snapshot: <Args::Actor as PersistentActor>::Snapshot = match postcard::from_bytes(
            &bytes,
        ) {
            Err(err) => {
                warn!(
                    actor = format_args!("{}({actor_id})", type_name::<< Args as ActorArgs >::Actor
                    > ()), % err, "failed to deserialize snapshot"
                );

                return self.spawn_persistent(storage, actor_id, defaults()).await;
            }
            Ok(snapshot) => snapshot,
        };

        let args = Args::Actor::persistent_args(snapshot, runtime());

        self.spawn_persistent(storage, actor_id, args).await
    }
}

impl PersistentSpawnExt for RootContext {
    fn spawn_persistent<S, Args>(
        &self,
        _storage: &S,
        actor_id: ActorId,
        args: Args,
    ) -> impl Future<Output = Result<ActorRef<Args::Actor>, PersistenceError>> + Send
    where
        S: PersistentStorage,
        Args: ActorArgs,
        <Args as ActorArgs>::Actor: PersistentActor,
    {
        lazy(move |_| {
            let (hdl, actor) = spawn_with_id_impl(actor_id, &self.this_hdl, args);
            self.child_hdls.lock().unwrap().push(hdl.downgrade());
            Ok(actor)
        })
    }

    async fn respawn<S, B>(
        &self,
        storage: &S,
        actor_id: ActorId,
        runtime: B::RuntimeArgs,
    ) -> Result<ActorRef<B>, PersistenceError>
    where
        S: PersistentStorage,
        B: Actor + PersistentActor,
    {
        let bytes = storage.try_read(actor_id).await?;
        let snapshot: B::Snapshot =
            postcard::from_bytes(&bytes).map_err(PersistenceError::DeserializeError)?;
        let args = B::persistent_args(snapshot, runtime);
        let actor = self.spawn_persistent(storage, actor_id, args).await?;

        Ok(actor)
    }

    async fn respawn_or<S, Args>(
        &self,
        storage: &S,
        actor_id: ActorId,
        runtime: impl FnOnce() -> <<Args as ActorArgs>::Actor as PersistentActor>::RuntimeArgs,
        defaults: impl FnOnce() -> Args,
    ) -> Result<ActorRef<Args::Actor>, PersistenceError>
    where
        S: PersistentStorage,
        Args: ActorArgs,
        <Args as ActorArgs>::Actor: PersistentActor,
    {
        let bytes = match storage.try_read(actor_id).await {
            Err(err) => {
                debug!(
                    actor = format_args!("{}({actor_id})", type_name::<< Args as ActorArgs >::Actor
                    > ()), % err, "failed to read snapshot"
                );

                return self.spawn_persistent(storage, actor_id, defaults()).await;
            }
            Ok(bytes) => bytes,
        };

        let snapshot: <Args::Actor as PersistentActor>::Snapshot = match postcard::from_bytes(
            &bytes,
        ) {
            Err(err) => {
                warn!(
                    actor = format_args!("{}({actor_id})", type_name::<< Args as ActorArgs >::Actor
                    > ()), % err, "failed to deserialize snapshot"
                );

                return self.spawn_persistent(storage, actor_id, defaults()).await;
            }
            Ok(snapshot) => snapshot,
        };

        let args = Args::Actor::persistent_args(snapshot, runtime());

        self.spawn_persistent(storage, actor_id, args).await
    }
}

impl<A> PersistentContextExt<A> for Context<A>
where
    A: Actor + PersistentActor,
{
    fn save_snapshot<S: PersistentStorage>(
        &self,
        storage: &S,
        state: &A,
    ) -> impl Future<Output = anyhow::Result<()>> + Send {
        let snapshot = A::Snapshot::from(state);
        let actor_id = self.id();

        async move {
            storage
                .try_write(actor_id, postcard::to_stdvec(&snapshot)?)
                .await?;

            Ok(())
        }
    }
}
