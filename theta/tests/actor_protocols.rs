#![cfg(all(feature = "macros", feature = "http", feature = "mcp"))]
use serde::{Deserialize, Serialize};
use theta::prelude::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicMessage {
    value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HttpOnlyMessage {
    value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HiddenMessage {
    value: String,
}

#[derive(Debug)]
struct ProtocolActor;

#[test]
fn actor_macro_generates_http_metadata() {
    let surface = <ProtocolActor as theta::http::ActorHttpSurface>::http_surface();

    assert_eq!(surface.actor_name, "ProtocolActor");
    assert_eq!(surface.operations.len(), 2);
    assert_eq!(surface.operations[0].name, "public-message");
    assert_eq!(surface.operations[1].name, "http-only-message");
}

#[test]
fn actor_macro_generates_mcp_tool_metadata() {
    let surface = <ProtocolActor as theta::mcp::ActorMcpSurface>::mcp_surface();

    assert_eq!(surface.actor_name, "ProtocolActor");
    assert_eq!(surface.tools.len(), 1);
    assert_eq!(surface.tools[0].name, "protocol_actor.public_message");
    assert_eq!(surface.tools[0].message.rust_name, "PublicMessage");
}

#[actor(uuid::uuid!("54cc4649-f365-4455-b525-7bd5fe22d2e2"))]
impl Actor for ProtocolActor {
    const _: () = async |m: PublicMessage| -> String { m.value };
    #[actor_mcp(skip)]
    const _: () = async |m: HttpOnlyMessage| -> String { m.value };
    #[actor_http(skip)]
    #[actor_mcp(skip)]
    const _: () = async |m: HiddenMessage| -> String { m.value };
}
