//! Platform compatibility layer for native/WASM targets.
//!
//! # Implementations
//!
//! - Native uses Tokio tasks and a `DashMap`.
//! - Browser WASM uses `wasm_bindgen_futures::spawn_local` and a locked map.
//! - Both expose common task, time, selection, and task-local APIs.
use std::future::Future;

pub use map::ConcurrentMap;
#[cfg(feature = "remote")]
pub use map::Entry;

/// A task-local scope restored on every poll (including browser WASM).
#[cfg(feature = "remote")]
macro_rules! compat_task_local {
    ($vis:vis static $name:ident : $ty:ty;) => {
        mod __compat_tl_inner {
            use super::*;
            tokio::task_local! { pub(super) static INNER: Option<$ty>; }
        }

        $vis struct $name;
        impl $name {
            pub fn get(&self) -> $ty {
                self.try_get().expect(concat!("task-local `", stringify!($name), "` not set"))
            }

            pub fn try_get(&self) -> Option<$ty> {
                __compat_tl_inner::INNER.try_with(Clone::clone).ok().flatten()
            }

            pub fn with<R>(&self, f: impl FnOnce(&$ty) -> R) -> R {
                __compat_tl_inner::INNER.with(|value| f(value.as_ref().expect("task-local not set")))
            }

            pub async fn scope<F: std::future::Future>(&self, value: $ty, future: F) -> F::Output {
                __compat_tl_inner::INNER.scope(Some(value), future).await
            }

            pub fn sync_scope<R>(&self, value: $ty, f: impl FnOnce() -> R) -> R {
                __compat_tl_inner::INNER.sync_scope(Some(value), f)
            }

            #[cfg(feature = "ts")]
            pub fn clear_scope<R>(&self, f: impl FnOnce() -> R) -> R {
                __compat_tl_inner::INNER.sync_scope(None, f)
            }
        }
    };
}

/// A timeout error, analogous to `tokio::time::error::Elapsed`.
#[derive(Debug, Clone)]
pub struct Elapsed;

#[cfg(not(wasm_browser))]
mod map {
    use std::hash::Hash;

    #[cfg(feature = "remote")]
    use dashmap::mapref::entry as dash_entry;

    /// Thin wrapper around `DashMap` exporting a consistent API.
    pub struct ConcurrentMap<K, V>(dashmap::DashMap<K, V>);

    #[cfg(feature = "remote")]
    pub struct OccupiedEntry<'a, K, V>(dash_entry::OccupiedEntry<'a, K, V>);

    #[cfg(feature = "remote")]
    pub struct VacantEntry<'a, K, V>(dash_entry::VacantEntry<'a, K, V>);

    #[cfg(feature = "remote")]
    pub enum Entry<'a, K, V> {
        Occupied(OccupiedEntry<'a, K, V>),
        Vacant(VacantEntry<'a, K, V>),
    }

    impl<K: Eq + Hash + std::fmt::Debug, V: std::fmt::Debug> std::fmt::Debug for ConcurrentMap<K, V> {
        fn fmt(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            fmt.debug_tuple("ConcurrentMap").field(&self.0).finish()
        }
    }

    impl<K: Eq + Hash, V> Default for ConcurrentMap<K, V> {
        fn default() -> Self {
            Self(dashmap::DashMap::default())
        }
    }

    #[cfg(feature = "remote")]
    impl<K: Eq + Hash + Clone, V> OccupiedEntry<'_, K, V> {
        pub(crate) fn get(&self) -> &V {
            self.0.get()
        }

        pub(crate) fn insert(&mut self, val: V) -> V {
            self.0.insert(val)
        }

        pub(crate) fn remove(self) -> V {
            self.0.remove()
        }
    }

    #[cfg(feature = "remote")]
    impl<K: Eq + Hash + Clone, V> VacantEntry<'_, K, V> {
        pub(crate) fn insert(self, val: V) {
            self.0.insert(val);
        }
    }

    #[cfg(feature = "remote")]
    impl<K: Eq + Hash + Clone, V> ConcurrentMap<K, V> {
        pub(crate) fn entry(&self, key: K) -> Entry<'_, K, V> {
            match self.0.entry(key) {
                dashmap::Entry::Occupied(entry) => Entry::Occupied(OccupiedEntry(entry)),
                dashmap::Entry::Vacant(entry) => Entry::Vacant(VacantEntry(entry)),
            }
        }
    }

    impl<K: Eq + Hash + Clone, V: Clone> ConcurrentMap<K, V> {
        pub(crate) fn get<Q>(&self, key: &Q) -> Option<V>
        where
            K: std::borrow::Borrow<Q>,
            Q: Eq + Hash + ?Sized,
        {
            self.0.get(key).map(|r| r.value().clone())
        }
    }

    impl<K: Eq + Hash + Clone, V> ConcurrentMap<K, V> {
        /// Borrow through the `DashMap` read guard without cloning the value.
        #[cfg(any(feature = "monitor", feature = "remote"))]
        pub(crate) fn with<Q, F, R>(&self, key: &Q, func: F) -> Option<R>
        where
            K: std::borrow::Borrow<Q>,
            Q: Eq + Hash + ?Sized,
            F: FnOnce(&V) -> R,
        {
            self.0.get(key).map(|r| func(r.value()))
        }

        pub(crate) fn insert(&self, key: K, val: V) -> Option<V> {
            self.0.insert(key, val)
        }

        pub(crate) fn remove<Q>(&self, key: &Q) -> Option<(K, V)>
        where
            K: std::borrow::Borrow<Q>,
            Q: Eq + Hash + ?Sized,
        {
            self.0.remove(key)
        }
    }
}

#[cfg(wasm_browser)]
mod map {
    use std::{collections::HashMap, hash::Hash, sync::Mutex};

    /// Mirror Theta's `DashMap` API with a `Mutex<HashMap>` on browser WASM.
    #[derive(Debug)]
    pub struct ConcurrentMap<K, V>(Mutex<HashMap<K, V>>);

    #[cfg(feature = "remote")]
    pub struct OccupiedEntry<'a, K, V> {
        guard: std::sync::MutexGuard<'a, HashMap<K, V>>,
        key: K,
    }

    #[cfg(feature = "remote")]
    pub struct VacantEntry<'a, K, V> {
        guard: std::sync::MutexGuard<'a, HashMap<K, V>>,
        key: K,
        _phantom: std::marker::PhantomData<V>,
    }

    #[cfg(feature = "remote")]
    pub enum Entry<'a, K, V> {
        Occupied(OccupiedEntry<'a, K, V>),
        Vacant(VacantEntry<'a, K, V>),
    }

    impl<K, V> Default for ConcurrentMap<K, V> {
        fn default() -> Self {
            Self(Mutex::new(HashMap::new()))
        }
    }

    #[cfg(feature = "remote")]
    impl<K: Eq + Hash + Clone, V> OccupiedEntry<'_, K, V> {
        pub(crate) fn get(&self) -> &V {
            self.guard.get(&self.key).unwrap()
        }

        pub(crate) fn insert(&mut self, val: V) -> V {
            self.guard.insert(self.key.clone(), val).unwrap()
        }

        pub(crate) fn remove(mut self) -> V {
            self.guard.remove(&self.key).unwrap()
        }
    }

    #[cfg(feature = "remote")]
    impl<K: Eq + Hash + Clone, V> VacantEntry<'_, K, V> {
        pub(crate) fn insert(mut self, val: V) {
            self.guard.insert(self.key.clone(), val);
        }
    }

    #[cfg(feature = "remote")]
    impl<K: Eq + Hash + Clone, V> ConcurrentMap<K, V> {
        pub(crate) fn entry(&self, key: K) -> Entry<'_, K, V> {
            let guard = self.0.lock().unwrap();

            if guard.contains_key(&key) {
                Entry::Occupied(OccupiedEntry { guard, key })
            } else {
                Entry::Vacant(VacantEntry {
                    guard,
                    key,
                    _phantom: std::marker::PhantomData,
                })
            }
        }
    }

    impl<K: Eq + Hash + Clone, V: Clone> ConcurrentMap<K, V> {
        pub(crate) fn get<Q>(&self, key: &Q) -> Option<V>
        where
            K: std::borrow::Borrow<Q>,
            Q: Eq + Hash + ?Sized,
        {
            self.0.lock().unwrap().get(key).cloned()
        }
    }

    impl<K: Eq + Hash + Clone, V> ConcurrentMap<K, V> {
        #[cfg(any(feature = "monitor", feature = "remote"))]
        pub(crate) fn with<Q, F, R>(&self, key: &Q, func: F) -> Option<R>
        where
            K: std::borrow::Borrow<Q>,
            Q: Eq + Hash + ?Sized,
            F: FnOnce(&V) -> R,
        {
            let guard = self.0.lock().unwrap();

            guard.get(key).map(func)
        }

        pub(crate) fn insert(&self, key: K, val: V) -> Option<V> {
            self.0.lock().unwrap().insert(key, val)
        }

        pub(crate) fn remove<Q>(&self, key: &Q) -> Option<(K, V)>
        where
            K: std::borrow::Borrow<Q>,
            Q: Eq + Hash + ?Sized,
        {
            let mut guard = self.0.lock().unwrap();

            guard.remove_entry(key)
        }
    }
}

#[cfg(not(wasm_browser))]
pub fn spawn<F>(future: F)
where
    F: Future<Output = ()> + Send + 'static,
{
    tokio::spawn(future);
}

#[cfg(not(wasm_browser))]
pub async fn timeout<F: Future>(
    duration: std::time::Duration,
    future: F,
) -> Result<F::Output, Elapsed> {
    tokio::time::timeout(duration, future)
        .await
        .map_err(|_| Elapsed)
}

#[cfg(wasm_browser)]
pub(crate) fn spawn<F>(future: F)
where
    F: Future<Output = ()> + 'static,
{
    wasm_bindgen_futures::spawn_local(future);
}

#[cfg(wasm_browser)]
pub(crate) async fn timeout<F: Future>(
    duration: std::time::Duration,
    future: F,
) -> Result<F::Output, Elapsed> {
    n0_future::time::timeout(duration, future)
        .await
        .map_err(|_| Elapsed)
}

impl std::fmt::Display for Elapsed {
    fn fmt(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(fmt, "deadline has elapsed")
    }
}

impl std::error::Error for Elapsed {}
