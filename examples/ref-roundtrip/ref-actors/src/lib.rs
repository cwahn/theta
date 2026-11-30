use serde::{Deserialize, Serialize};
use theta::prelude::{Actor, ActorRef, actor};
use theta_macros::ActorArgs;
#[cfg(feature = "ts")]
use theta_macros::TsType;

const ITEM_UUID: uuid::Uuid = uuid::uuid!("f1a2b3c4-d5e6-7890-abcd-0123456789ab");
const DEPOT_UUID: uuid::Uuid = uuid::uuid!("b0c1d2e3-f4a5-6789-bcde-f01234567890");

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TsType))]
pub struct Ping;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TsType))]
pub struct Bump;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TsType))]
pub struct GetCount;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TsType))]
pub struct ItemState {
    pub label: String,
    pub count: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ActorArgs)]
pub struct Item {
    pub label: String,
    pub count: u32,
}

#[actor(ITEM_UUID, ts)]
impl Actor for Item {
    type View = ItemState;

    const _: () = async |_: Ping| -> String { format!("pong:{}", self.label) };

    const _: () = async |_: Bump| {
        self.count += 1;
    };

    const _: () = async |_: GetCount| -> u32 { self.count };

    fn hash_code(&self) -> u64 {
        u64::from(self.count)
    }
}

impl From<&Item> for ItemState {
    fn from(i: &Item) -> Self {
        Self {
            label: i.label.clone(),
            count: i.count,
        }
    }
}

/// T1: `ask(SpawnItem)` returns `ActorRef<Item>` — `ActorRef` as return value.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TsType))]
pub struct SpawnItem {
    pub label: String,
}

/// T2: `ask(Relay)` — `ActorRef`<Item> as a field inside the request message.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TsType))]
pub struct Relay {
    pub target: ActorRef<Item>,
}

/// T3: `ask(GetBundle)` returns `Bundle` — struct with two `ActorRef` fields.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TsType))]
pub struct GetBundle;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TsType))]
pub struct Bundle {
    pub a: ActorRef<Item>,
    pub b: ActorRef<Item>,
}

/// T4: `ask(GetGroup)` returns `Group` — struct with Vec<`ActorRef`<Item>>.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TsType))]
pub struct GetGroup;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TsType))]
pub struct Group {
    pub members: Vec<ActorRef<Item>>,
}

/// T5: `ask(GetNested)` — `ActorRef` inside a nested plain struct.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TsType))]
pub struct GetNested;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TsType))]
pub struct Shelf {
    pub item: ActorRef<Item>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TsType))]
pub struct Container {
    pub inner: Shelf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TsType))]
pub struct DepotState {
    pub count: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ActorArgs)]
pub struct Depot {
    /// Live `Item` refs — skipped in serde so `spawnDepot({})` works from TS.
    #[serde(skip)]
    pub items: Vec<ActorRef<Item>>,
}

#[actor(DEPOT_UUID, ts)]
impl Actor for Depot {
    type View = DepotState;

    const _: () = async |msg: SpawnItem| -> ActorRef<Item> {
        let item_ref = ctx.spawn(Item {
            label: msg.label,
            count: 0,
        });

        self.items.push(item_ref.clone());

        item_ref
    };

    const _: () = async |msg: Relay| -> String {
        msg.target
            .send(Ping)
            .no_timeout()
            .await
            .unwrap_or_else(|_| "relay-error".to_string())
    };

    const _: () = async |_: GetBundle| -> Bundle {
        Bundle {
            a: self.items[0].clone(),
            b: self.items[1].clone(),
        }
    };

    const _: () = async |_: GetGroup| -> Group {
        Group {
            members: self.items.clone(),
        }
    };

    const _: () = async |_: GetNested| -> Container {
        Container {
            inner: Shelf {
                item: self.items[0].clone(),
            },
        }
    };

    fn hash_code(&self) -> u64 {
        self.items.len() as u64
    }
}

impl From<&Depot> for DepotState {
    fn from(d: &Depot) -> Self {
        Self {
            count: u32::try_from(d.items.len()).unwrap_or(u32::MAX),
        }
    }
}
