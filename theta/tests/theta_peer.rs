#![cfg(feature = "macros")]

use serde::{Deserialize, Serialize};
use theta::prelude::*;
#[cfg(feature = "remote")]
use uuid::{Uuid, uuid};

#[cfg(feature = "remote")]
pub const ADDER_UUID: Uuid = uuid!("a0d0e201-0000-4000-8000-000000000001");

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Num {
    pub value: i64,
}

#[derive(Debug, Clone, ActorArgs, Serialize, Deserialize)]
pub struct Adder {
    pub delta: i64,
}

#[actor(ADDER_UUID, no_http, no_mcp)]
impl Actor for Adder {
    const _: () = async |n: Num| -> Num {
        Num {
            value: n.value + self.delta,
        }
    };
}
