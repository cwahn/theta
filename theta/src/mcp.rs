//! Actor MCP tool metadata, without dispatch or schema generation.
use crate::actor::Actor;

pub trait ActorMcpSurface: Actor {
    fn mcp_surface() -> McpActorDef;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpTypeDef {
    pub rust_name: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpToolDef {
    pub name: &'static str,
    pub message: McpTypeDef,
    pub return_rust_name: &'static str,
    pub tag: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpActorDef {
    pub actor_name: &'static str,
    pub tools: Vec<McpToolDef>,
}
