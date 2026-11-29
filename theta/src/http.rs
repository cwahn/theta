//! Actor HTTP operation metadata, without routing or schema generation.
use crate::actor::Actor;

pub trait ActorHttpSurface: Actor {
    fn http_surface() -> HttpActorDef;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpTypeDef {
    pub rust_name: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpOperationDef {
    pub name: &'static str,
    pub message: HttpTypeDef,
    pub return_rust_name: &'static str,
    pub tag: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpActorDef {
    pub actor_name: &'static str,
    pub operations: Vec<HttpOperationDef>,
}
