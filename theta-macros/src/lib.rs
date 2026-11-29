//! Procedural macros for defining Theta actors and deriving their arguments.
use proc_macro::TokenStream;

mod actor;
mod actor_protocols;
#[cfg(feature = "persistence")]
mod persistent_actor;
#[cfg(feature = "ts")]
mod ts;
#[cfg(feature = "ts")]
mod ts_type;

/// Attribute macro for implementing actors with automatic message handling.
///
/// # Default Implementations
///
/// The macro automatically provides default implementations for:
/// - `type View = Nil;` unless a custom view is specified.
/// - `const _: () = {};` unless custom message handlers are specified.
///
/// # Usage
///
/// ## Basic actor (no custom View or message handlers)
/// ```
/// use theta::prelude::*;
///
/// #[derive(Debug, Clone, ActorArgs)]
/// struct MyActor { value: i32 }
///
/// #[actor("12345678-1234-5678-9abc-123456789abc")]
/// impl Actor for MyActor {}
/// ```
///
/// ## Actor with message handlers
/// ```
/// use theta::prelude::*;
/// use serde::{Serialize, Deserialize};
///
/// #[derive(Debug, Clone, ActorArgs)]
/// struct MyActor { value: i32 }
///
/// #[derive(Debug, Clone, Serialize, Deserialize)]
/// struct Increment(i32);
///
/// #[actor("12345678-1234-5678-9abc-123456789abc")]
/// impl Actor for MyActor {
///     const _: () = {
///         async |Increment(amount): Increment| {
///             self.value += amount;
///         };
///     };
/// }
/// ```
///
/// # Arguments
///
/// * `uuid` uniquely identifies this actor type for remote communication.
///   - For a string literal, use UUID format as shown above.
///   - Generate the UUID once and keep it stable for the actor type.
///
/// ## Optional Parameters
/// * `no_http` and `no_mcp` opt out of the corresponding protocol metadata.
/// * `#[actor_http(skip)]` and `#[actor_mcp(skip)]` exclude a handler.
///   - Use `export` to opt back in to an enabled surface.
///
/// # Return
///
/// Generates a complete actor implementation including:
/// * `Actor` trait implementation with message processing
/// * Message enum type containing all handled message variants
/// * `ProcessMessage` trait implementation for message routing
/// * Remote communication support with serialization/deserialization
///
/// # Errors
///
/// Compilation errors may occur if:
/// * UUID string is not a valid UUID format
/// * Actor implementation is malformed or missing required elements
/// * Message handler closures have invalid signatures
///
/// # Notes
///
/// * Handler message types must implement `Serialize + Deserialize`.
/// * Actor state type must implement `Clone + Debug`
/// * Define handlers as async closures in `const _: () = {};` blocks.
#[proc_macro_attribute]
pub fn actor(args: TokenStream, src: TokenStream) -> TokenStream {
    actor::actor_impl(args, src)
}

/// Implement snapshot-based persistence, using the snapshot as actor arguments.
///
/// # Defaults
///
/// - Use `#[theta(snapshot = SnapshotType)]` to override `Self`.
/// - Runtime arguments are `()`; implement the trait manually to use others.
#[cfg(feature = "persistence")]
#[proc_macro_derive(PersistentActor, attributes(theta))]
pub fn derive_persistent_actor(src: TokenStream) -> TokenStream {
    persistent_actor::derive(src)
}

/// Derive macro for actor argument types with automatic trait implementations.
///
/// # Usage
///
/// ## Auto-args pattern (recommended)
/// The derived traits let you spawn an actor without explicit conversion.
/// ```no_run
/// use theta::prelude::*;
///
/// #[derive(Debug, Clone, ActorArgs)]
/// struct MyActor { value: i32 }
///
/// #[actor("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee")]
/// impl Actor for MyActor {}
///
/// // Usage: auto-args pattern
/// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
/// # let ctx = RootContext::default();
/// let actor = ctx.spawn(MyActor { value: 42 });
/// # Ok(())
/// # }
/// ```
///
/// ## Custom implementation pattern
/// For actors with custom initialization logic:
/// ```
/// use theta::prelude::*;
///
/// #[derive(Debug, Clone, ActorArgs)]
/// struct DatabaseActor {
///     connection_string: String,
///     pool_size: usize,
/// }
///
/// #[actor("11111111-2222-3333-4444-555555555555")]
/// impl Actor for DatabaseActor {}
///
/// impl DatabaseActor {
///     pub fn new(connection_string: String) -> Self {
///         Self {
///             connection_string,
///             pool_size: 10, // default pool size
///         }
///     }
/// }
/// ```
///
/// # Arguments
///
/// Apply this derive to a struct with all fields needed for initialization.
///
/// # Return
///
/// Automatically generates implementations for:
/// * `Clone` lets the same arguments be used to spawn multiple actors.
/// * `From<&Self> for Self` converts borrowed arguments to owned arguments.
///
/// # Errors
///
/// Compilation errors may occur if:
/// * Applied to non-struct types (enums, unions not supported)
/// * Struct contains fields that do not implement `Clone`
/// * Struct has generic parameters that don't meet trait bounds
///
/// # Notes
///
/// * This derive macro is specifically designed for actor argument structs
/// * Works seamlessly with the `#[actor]` attribute macro
/// * Enables both direct instantiation and auto-args spawning patterns
/// * All fields must be cloneable for the generated `Clone` implementation.
///
/// # Generated Implementations
///
/// The macro automatically generates:
/// - `Clone` trait (required for all actor args)
/// - `From<&Self> for Self` converts borrowed arguments for spawning.
#[proc_macro_derive(ActorArgs)]
pub fn derive_actor_args(src: TokenStream) -> TokenStream {
    actor::derive_actor_args_impl(src)
}

/// Derive TypeScript interfaces for structs.
///
/// # Output
///
/// - Emits `export interface StructName { field: tsType; ... }`.
/// - Emits nothing without the `ts` feature.
#[proc_macro_derive(TsType)]
pub fn derive_ts_type(src: TokenStream) -> TokenStream {
    #[cfg(feature = "ts")]
    {
        ts_type::derive_ts_type_impl(src)
    }

    #[cfg(not(feature = "ts"))]
    {
        let _ = src;

        TokenStream::new()
    }
}
