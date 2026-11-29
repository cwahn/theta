# Graceful Serde — PEER-Dispatched ActorRef Serialization

*Supersedes: `encode-decode.md` (Encode/Decode traits abandoned — UX cost too high)*

## Problem

The original `ActorRef<A>` Serde implementation always used `ActorRefDto`.
It panicked when called outside a `PEER` task-local scope, including from JS/WASM.

The Encode/Decode approach solved this by removing serde from `ActorRef` entirely,
but introduced unacceptable UX ceremony: new traits, `#[derive(Data)]` on user types
containing `ActorRef`, and `impl_codec_serde!` in user code.

## Solution

Use `PEER.try_get()` as a mode discriminator inside the existing serde impls:

| `PEER.try_get()` | Context | Serialize | Deserialize |
|---|---|---|---|
| `Some(peer)` | Network (remote handler) | `ActorRefDto` (existing logic, unchanged) | Full resolution via `ActorRefDto` (existing logic, unchanged) |
| `None` | Outside network scope, except `wasm32 + ts` | Serialize `ActorId` | Local lookup by `ActorId` |
| `None` | `wasm32 + ts`, with `remote` enabled | Preserve the JS actor-ref wrapper | Extract the inner actor ref from the wrapper |

### Why this works

- **Network serialization** uses `PEER.scope()` or `PEER.sync_scope()` to select the DTO path. Some framework call sites use the DTO directly.
- **JS/WASM conversion** clears the scope before calling Serde. On `wasm32 + ts`, the fallback uses `serde_wasm_bindgen::preserve`. See [TypeScript integration](ts-integration.md).
- With `remote` disabled, `ActorRef` does not implement Serde.

### Hot-path cost

Zero. One well-predicted branch (`Some` in network path, `None` at JS boundary) replaces one always-succeeds `.expect()`.

### Wire compatibility

The `ActorRefDto` encoding is unchanged. This does not imply compatibility with
alpha.56 for forwarding or monitoring: those operations use different frames.

## Implementation

### 1. `try_get()` on `compat_task_local!`

Both native and browser WASM use a Tokio task-local `Option<Peer>`.
`try_get()` returns a clone of the current peer, or `None` if it is unset or
explicitly cleared. Async scopes restore the previous value between polls.

### 2. Updated `impl Serialize for ActorRef<A>`

The following Serde snippets show the actor-ID fallback; the `wasm32 + ts`
implementation uses the JS wrapper instead.

```rust
impl<A: Actor> Serialize for ActorRef<A> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match PEER.try_get() {
            Some(_) => ActorRefDto::from(self).serialize(serializer),
            None => self.id().serialize(serializer),
        }
    }
}
```

### 3. Updated `impl Deserialize for ActorRef<A>`

```rust
impl<'de, A: Actor> Deserialize<'de> for ActorRef<A> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match PEER.try_get() {
            Some(_) => ActorRefDto::deserialize(deserializer)?
                .try_into()
                .map_err(|e| serde::de::Error::custom(format!(
                    "failed to construct ActorRef from ActorRefDto: {e}"
                ))),
            None => {
                let actor_id = ActorId::deserialize(deserializer)?;
                ActorRef::<A>::lookup_local_impl(actor_id.as_bytes())
                    .map_err(|e| serde::de::Error::custom(format!(
                        "failed to lookup local ActorRef: {e}"
                    )))
            }
        }
    }
}
```

## Decisions

| ID | Decision |
|----|----------|
| G1 | `PEER.try_get()` is the sole mode discriminator — no new traits, no new derives |
| G2 | `None` serialize fallback: `ActorId` (sufficient for local-only contexts) |
| G3 | `None` deserialize fallback: local lookup by `ActorId` (error if not found) |
| G4 | With `remote` and `wasm32 + ts`, the `None` arm uses the preserve path |
| G5 | Existing `From<&ActorRef<A>> for ActorRefDto` and `TryFrom<ActorRefDto>` unchanged — only called when PEER is present |
| G6 | The DTO path is unchanged; forwarding and monitoring compatibility is separate |
