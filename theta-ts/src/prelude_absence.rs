//! Compile-fail tests for names gated out of the prelude.
theta::__theta_if_remote! {
    @disabled
    /// ```compile_fail,E0432
    /// use theta_ts::prelude::RemoteError;
    /// ```
    /// ```compile_fail,E0432
    /// use theta_ts::prelude::Tag;
    /// ```
    /// ```compile_fail,E0432
    /// use theta_ts::prelude::monitor;
    /// ```
    mod remote_exports {}
}

theta::__theta_if_persistence! {
    @disabled
    /// ```compile_fail,E0432
    /// use theta_ts::prelude::PersistentActor;
    /// ```
    /// ```compile_fail,E0432
    /// use theta_ts::prelude::PersistentContextExt;
    /// ```
    /// ```compile_fail,E0432
    /// use theta_ts::prelude::PersistentSpawnExt;
    /// ```
    /// ```compile_fail,E0432
    /// use theta_ts::prelude::PersistentStorage;
    /// ```
    mod persistence_exports {}
}
