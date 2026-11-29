//! Base types and utilities used throughout the framework.
use std::{
    any::Any,
    fmt::{Debug, Display},
};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::actor::Actor;

const HEX: &[u8; 16] = b"0123456789abcdef";

/// Actor identifier type for named bindings and lookups.
///
/// # Rationale
///
/// 1. To support allocation-restricted targets
/// 2. To discourage global bindings and lookups for locality and security
pub type Ident = [u8; 16];

/// An empty `View` for actors that do not send state updates to monitors.
///
/// # Example
///
/// ```
/// use theta::prelude::*;
///
/// #[derive(Debug, Clone, ActorArgs)]
/// struct MyActor;
///
/// #[actor("12345678-1234-5678-9abc-123456789abc")]
/// impl Actor for MyActor {}
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Nil;

/// Errors that can occur during operations over bindings.
#[derive(Debug, Clone, Error, Serialize, Deserialize)]
pub enum BindingError {
    #[error("invalid identifier")]
    InvalidIdent,
    #[error("actor not found")]
    NotFound,
    #[error("actor type id mismatch")]
    TypeMismatch,
    #[error("actor ref downcast failed")]
    DowncastError,
    #[cfg(feature = "remote")]
    #[error(transparent)]
    SerializeError(#[from] postcard::Error),
}

/// Errors that can occur when monitoring actor status.
///
/// # Wire format
///
/// The inter-peer error type is independent of feature flags.
#[derive(Debug, Clone, Error, Serialize, Deserialize)]
pub enum MonitorError {
    #[error(transparent)]
    BindingError(#[from] BindingError),
    #[error("failed to send signal")]
    SigSendError,
}

pub(crate) struct Hex<'a, const N: usize>(pub(crate) &'a [u8; N]);

/// Parse a string as a UUID or pad a short name to a 16-byte identifier.
///
/// # Distinction
///
/// - Textual UUIDs use 32 or more bytes, so they cannot fit as short names.
/// - A short ASCII name cannot have a UUID variant byte at offset eight.
pub(crate) fn parse_ident(text: &str) -> Result<Ident, BindingError> {
    match Uuid::try_parse(text) {
        Err(_) => {
            let bytes = text.as_bytes();

            if bytes.len() > 16 {
                return Err(BindingError::InvalidIdent);
            }

            let mut ident = [0u8; 16];

            ident[..bytes.len()].copy_from_slice(bytes);

            Ok(ident)
        }
        Ok(uuid) => Ok(*uuid.as_bytes()),
    }
}

/// Extract panic message from panic payload for error updateing.
pub(crate) fn panic_msg(payload: Box<dyn Any + Send>) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        text.to_string()
    } else if let Ok(text) = payload.downcast::<String>() {
        *text
    } else {
        "<non-string panic payload>".to_string()
    }
}

impl<T: Actor> From<&T> for Nil {
    fn from(_: &T) -> Self {
        Self
    }
}

impl Display for Hex<'_, 16> {
    fn fmt(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut out = [0u8; 32];

        for (idx, byte) in self.0.iter().enumerate() {
            out[idx * 2] = HEX[(byte >> 4) as usize];
            out[idx * 2 + 1] = HEX[(byte & 0x0f) as usize];
        }

        write!(fmt, "{}", unsafe { std::str::from_utf8_unchecked(&out) })
    }
}

impl Display for Hex<'_, 32> {
    fn fmt(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut out = [0u8; 64];

        for (idx, byte) in self.0.iter().enumerate() {
            out[idx * 2] = HEX[(byte >> 4) as usize];
            out[idx * 2 + 1] = HEX[(byte & 0x0f) as usize];
        }

        write!(fmt, "{}", unsafe { std::str::from_utf8_unchecked(&out) })
    }
}
