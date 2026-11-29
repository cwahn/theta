# ref-roundtrip integration tests

End-to-end tests that verify `ActorRef` serialization round-trips across the
WASM/TypeScript ↔ native Rust boundary.

## Structure

```
ref-actors/     Rust crate — test actors (compiled to WASM for TS, native for the host)
native/         Native Rust binary — boots actors and waits for connections
test-app/       Vite dev server + Playwright test suite
```

## Running locally

### 1. Build the native binary

```bash
cargo build -p ref-roundtrip-native
```

### 2. Install Node dependencies + Playwright browser

```bash
cd examples/ref-roundtrip/test-app
npm install
npx playwright install chromium
```

### 3. Run the tests

```bash
npm test
```

Playwright starts the Vite dev server (which in turn runs `wasm-pack`), launches
the native binary, opens a headless Chromium, and checks that all six round-trip
scenarios report `✓ pass`.

## Test scenarios

| ID | Description |
|----|-------------|
| T1 | `send({ SpawnItem: { label } }).noTimeout()` returns an `ItemRef` |
| T2 | `send({ Relay: { target } }).noTimeout()` sends an `ItemRef` inside a message |
| T3 | `send({ GetBundle: null }).noTimeout()` returns a struct with two item refs |
| T4 | `send({ GetGroup: null }).noTimeout()` returns a vector of item refs |
| T5 | `send({ GetNested: null }).noTimeout()` returns an item ref in a nested struct |
| T6 | Reuses one item ref across sequential `Ping`, `Bump`, and `GetCount` requests |

Direct checks use `itemRef.send({ Ping: null }).noTimeout()`; the relay
scenario checks the response after the receiving peer calls the ref.
