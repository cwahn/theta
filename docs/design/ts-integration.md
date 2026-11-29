# TypeScript Integration — Preserve-Based ActorRef Isomorphism

## Problem

The original TS/WASM bridge in `theta-macros/src/ts.rs` special-cases `ActorRef` at
the top level of return types (`extract_actor_ref_inner`) but failed for any other
position.  Any nesting — `Vec<ActorRef<X>>`, `Option<ActorRef<X>>`,
`Struct { ref: ActorRef<X> }`, or deeper — falls through to `serde_wasm_bindgen`
which calls `ActorRef::serialize`.  That impl only works inside a `PEER` task-local
scope (it produces `ActorRefDto` for the network wire).  After the graceful serde
migration, calling outside `PEER` scope no longer panics — it produces an `ActorId`
string.  This is still **semantically wrong** at the JS boundary (JS receives a hex
string instead of an `XRef` wasm-bindgen class instance).

Scenarios the original bridge could not handle:

| Pattern | Example | Failure mode |
|---------|---------|-------------|
| `Vec<ActorRef<X>>` return | `GetWorkers → Vec<ActorRef<Worker>>` | `to_value` → ActorId strings (wrong type) |
| `Option<ActorRef<X>>` return | `GetCounter → Option<ActorRef<Counter>>` | `to_value` → ActorId string (wrong type) |
| Message field with `ActorRef` | `Ping { target: ActorRef<X> }` | `from_value` → deser error |
| View containing `ActorRef` | `Manager { worker: ActorRef<Counter> }` | `to_value` → ActorId strings (wrong type) |
| Spawn args with `ActorRef` | `Manager { worker: ActorRef<Counter> }` | `from_value` → deser error |
| `#[serde(skip)]` workaround | `ChatManager.rooms` | Data silently lost |

## Prerequisite — LANDED

The **graceful serde migration** (`docs/design/graceful-serde.md`) has landed.
`ActorRef`'s serde impls dispatch on `PEER.try_get()` — `Some` → network path
(DTO), `None` → platform fallback (`ActorId` on native; preserve on `wasm32 + ts`).

### Constraint: TsActor bound on wasm32+ts

On `wasm32 + ts`, the `Serialize`/`Deserialize` impls for `ActorRef<A>` require
`A: Actor + TsActor` (to access `WasmRef` for preserve).  This is enforced via
cfg-gated separate `impl` blocks.

**Consequence:** On `wasm32 + ts + remote`, where `Actor::Msg` requires
`Serialize + Deserialize`, all actors whose `ActorRef` appears in any serializable
type (message fields, return types, view types) must have `#[actor(UUID, ts)]`.

With `remote` disabled, `ActorRef` does not implement Serde. The local bridge
still works for serializable messages, views, and results that do not contain an actor ref.

## Solution

Use `serde_wasm_bindgen::preserve` to pass `ActorRef` through serde as opaque
`JsValue` handles — the `XRef` wasm_bindgen wrapper class instances.

### Core idea

On `wasm32 + ts + remote`, the non-network Serde path uses
`serde_wasm_bindgen::preserve`:

- **Serialize**: wrap `ActorRef<A>` → `<A as TsActor>::WasmRef` → `JsValue` →
  `preserve::serialize` passes it through.
- **Deserialize**: `preserve::deserialize` yields the raw `JsValue` → `TsActorRef::from_js_value`
  recovers the `WasmRef` → extract inner `ActorRef<A>`.

Because `preserve` is transparent to the serde data model, this works at **any
depth** in any container or struct — `Vec`, `Option`, `HashMap`, nested structs —
without any special-case pattern matching or additional derives on user types.

### Type isomorphism

For every Rust type `T`, the JS-side representation `Js(T)` is:

| `T` | `Js(T)` |
|-----|---------|
| `String` | `string` |
| `bool` | `boolean` |
| `u8`..`f64` | `number` |
| `Vec<T>` | `Js(T)[]` |
| `Option<T>` | `Js(T) \| null` |
| `HashMap<K,V>` | `Map<Js(K), Js(V)>` |
| `struct { a: T1, b: T2 }` | `{ a: Js(T1), b: Js(T2) }` |
| `enum (externally tagged)` | `{ Variant: Js(Fields) }` |
| **`ActorRef<X>`** | **`XRef` (opaque wasm_bindgen class)** |

This mapping is applied recursively by serde + preserve.  No case-by-case
code generation.

## Design

### 1. `TsActor` and `TsActorRef` traits

Defined in `theta::ts` and re-exported by `theta-ts`.

```rust
/// Implemented by #[actor(UUID, ts)] on the actor struct.
pub trait TsActor: Actor {
    type WasmRef: TsActorRef<Self>;
}

/// Implemented by #[actor(UUID, ts)] on the generated XRef struct.
pub trait TsActorRef<A: TsActor>: Sized + Into<JsValue> {
    fn from_ref(actor_ref: ActorRef<A>) -> Self;
    fn inner_ref(&self) -> ActorRef<A>;
    fn from_js_value(val: JsValue) -> Result<Self, JsValue>;
}
```

`Into<JsValue>` enables preserve during serialization.
`from_js_value` enables type-safe extraction during deserialization (uses
`TryFromJsValue` which is auto-derived by `#[wasm_bindgen]` for exported structs).
`inner_ref()` extracts the inner `ActorRef` from the wrapper.

Note: `JsCast` is NOT used as a supertrait because `#[wasm_bindgen]` does not
auto-derive `JsCast` for exported Rust structs — only for JS-imported types.
Instead, `from_js_value()` delegates to `TryFromJsValue` which IS auto-derived.

### 2. `ActorRef` serde impls — cfg-gated

Two cfg-gated `impl` blocks replace the single impl from graceful serde:

```rust
// Non-wasm32, or wasm32 without ts: original graceful serde
#[cfg(not(all(feature = "ts", target_arch = "wasm32")))]
impl<A: Actor> Serialize for ActorRef<A> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match PEER.try_get() {
            Some(_) => ActorRefDto::from(self).serialize(serializer),
            None => self.id().serialize(serializer),
        }
    }
}

// wasm32 + ts: preserve-based passthrough in the None arm
#[cfg(all(feature = "ts", target_arch = "wasm32"))]
impl<A: Actor + TsActor> Serialize for ActorRef<A> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match PEER.try_get() {
            Some(_) => ActorRefDto::from(self).serialize(serializer),
            None => {
                let wasm_ref = <A as TsActor>::WasmRef::from_ref(self.clone());
                let js_val: JsValue = wasm_ref.into();
                serde_wasm_bindgen::preserve::serialize(&js_val, serializer)
            }
        }
    }
}
```

The `Deserialize` fallback uses `preserve::deserialize` and `TsActorRef::from_js_value`
on `wasm32 + ts`, and actor-ID lookup elsewhere. Both implementations require `remote`.

**Note**: On wasm32+ts, the bound is `A: Actor + TsActor`.  See the TsActor constraint
in the Prerequisite section above.

### 3. Send and monitoring codegen (`theta-macros/src/ts.rs`)

Generated send exports decode the externally tagged message through
`theta::ts::from_js_value`. Each arm calls the Rust `send` builder; awaited
results use `theta::ts::to_js_value`, except unit returns, which become JS
`undefined`. These conversions clear the peer scope so nested actor refs remain
JS wrapper instances rather than DTOs.

`prep` subscribes for the initial view and returns `null` if no initial state
arrives. `initStream(callback)` subscribes for state updates and ignores
lifecycle status updates. Both use remote-aware monitoring when `remote` is
enabled and local monitoring otherwise.

### 4. Generated XRef class

`#[actor(UUID, ts)]` generates the wasm-bindgen class when `ts` is enabled on
`wasm32`. The class exposes `id`, `prep()`, `initStream(callback)`, and the
internal `__thetaSendForget`, `__thetaSendNoTimeout`, `__thetaSendTimeoutMillis`,
`__thetaSendTimeoutSecs`, and `__thetaSendTimeoutMicros` methods for actors with
messages. Vite's `theta:actors` module adds the typed builder to those classes:

```typescript
room.send({ SendMessage: message }).forget();
const history = await room.send({ GetHistory: null }).timeoutMillis(500);
```

The other await terminals are `noTimeout()`, `timeoutSecs(secs)`, and
`timeoutMicros(us)`. The builder is a Vite adapter, not a raw WASM export.

### 5. Free functions

For `ChatRoom`, the macro exports `spawnChatRoom(args)`,
`lookupChatRoomLocal(name)`, and `bindChatRoom(name, ref)`. With `remote`
enabled, it also exports the asynchronous `lookupChatRoom(url)`.

### 6. TypeScript type declarations

The `typescript_custom_section` emits types matching the serde externally-tagged
convention. `ActorRef<X>` positions map to `XRef`. The section also emits
`@theta-actor` metadata for Vite’s builder and React hook declarations.

```typescript
// Auto-generated in wasm-pack output

export type ChatRoomMsg = { SendMessage: SendMessage } | { GetHistory: GetHistory };

export interface ChatRoomReturns {
  SendMessage: void;
  GetHistory: ChatMessage[];
}

export type ChatRoomView = ChatMessage[];
```

Message types like `SendMessage`, `ChatMessage` etc. are NOT generated by theta —
they follow the serde externally-tagged JSON shape and the user defines them via
`#[derive(TsType)]` only if they want explicit TS interfaces.  Otherwise, the
plain-object shape is implicit from usage.

### 7. React hooks

`src/core/stream.ts` retains `CachedStream`, which shares an `initStream`
subscription per actor ID. The React hooks accept the generated refs through the
`ActorStreamable` interface. They do not need a generic actor descriptor.

## Performance

`serde_wasm_bindgen` does NOT serialize to bytes.  It directly constructs JS
objects via `Reflect` API — the same operations as hand-written conversion code.
`preserve` adds zero overhead: it passes the `JsValue` pointer through.
`from_js_value()` uses wasm-bindgen’s `TryFromJsValue`. `inner_ref()` clones the actor reference.

## Migration

- In Rust, replace `tell(msg)` with `send(msg).forget()` and `ask(msg).await`
  with `send(msg).no_timeout().await`.
- From `theta:actors`, replace `ref.tell(msg)` with `ref.send(msg).forget()` and
  `ref.ask(msg)` with `ref.send(msg).noTimeout()`.
- Actor refs in serializable WASM messages, views, and returns use the
  `wasm32 + ts + remote` Serde path and require `#[actor(UUID, ts)]` on the referenced actors.

## Framework-Site DTO Bypass

### Original problem

On `wasm32 + ts + remote`, the cfg-gated serde impls require `A: Actor + TsActor`.
Two internal framework sites previously attempted to serialize or deserialize
`ActorRef<A>` with only `A: Actor`:

| Site | Code | Error |
|------|------|-------|
| `AnyActorRef::serialize()` | `postcard::to_stdvec(&self)` | `ActorRef<A>: Serialize` needs `TsActor` |
| `Peer::lookup()` | `postcard::from_bytes::<ActorRef<A>>(&bytes)` | `ActorRef<A>: Deserialize` needs `TsActor` |

Both sites already used a `PEER` scope and only needed the DTO path. The
`TsActor` bound still applied at compile time, even though the fallback was
unreachable at those sites.

### Fix — Direct DTO Serialization

Bypass `ActorRef`'s serde impls at these two sites.  Serialize/deserialize
`ActorRefDto` directly:

```rust
// AnyActorRef::serialize — direct DTO
fn serialize(&self) -> Result<Vec<u8>, BindingError> {
    Ok(postcard::to_stdvec(&ActorRefDto::from(self))?)
}

// Peer::lookup — DTO then TryInto
let dto: ActorRefDto = postcard::from_bytes(&bytes)
    .map_err(RemoteError::DeserializeError)?;
let actor: ActorRef<A> = PEER
    .sync_scope(peer, || dto.try_into())
    .map_err(RemoteError::BindingError)?;
```

**DTO encoding**: Identical for this serialization path.  The original path (`postcard → Serialize for ActorRef
→ PEER.try_get() → Some → ActorRefDto`) produces the same bytes as the direct path
(`postcard → Serialize for ActorRefDto`).

**Side effects**: Unchanged.  `ActorRefDto::from()` has the same registration side
effect (binds weak ref for second-party actors).  `TryFrom<ActorRefDto>` uses
`PEER.get()` for second-party resolution — kept inside `PEER.sync_scope()`.

**Historical note**: Pre-graceful-serde (`ecc747ec`), the serde impls were unconditional
DTO conversion — no `PEER.try_get()` dispatch.  This fix restores the original
direct-DTO behavior at framework sites while preserving the graceful serde dispatch
for user-facing serde (JS boundary, platform fallback).

### Also Fixed

`serde.rs` imports `TsActorRef` to resolve the wrapper methods on `wasm32 + ts`.

## Decisions

| ID | Decision |
|----|----------|
| T1 | Use `serde_wasm_bindgen::preserve` for ActorRef at the JS boundary |
| T2 | On wasm32+ts, ActorRef serde bound is `A: Actor + TsActor` (preserve path). On other targets, `A: Actor` (ActorId fallback). |
| T3 | No new trait (ToJs/FromJs) needed — serde + preserve is sufficient |
| T4 | No additional derives needed on user message/view types |
| T5 | `#[derive(TsType)]` remains optional — for explicit TS interface generation only |
| T6 | The `#[actor(UUID, ts)]` macro codegen uses uniform serde paths for actor refs |
| T7 | Prerequisite: graceful serde migration (PEER.try_get() dispatch, not Encode/Decode) — LANDED |
| T8 | `TsActorRef` uses `Into<JsValue>` + `from_js_value()` (not `JsCast` — unavailable for exported structs) |
| T9 | React hooks rewritten to use generated XRef types directly |
| T10 | The generic ActorRef and ActorDescriptor are not used; CachedStream is retained |
| T11 | On wasm32+ts+remote, all actors whose `ActorRef` appears in Serialize types must have `#[actor(UUID, ts)]` |
| T12 | Framework-internal serde sites bypass `ActorRef` serde impls — serialize `ActorRefDto` directly |
