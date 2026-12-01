//! The desk's engine-making seam. The desk cannot depend on `vm_manager`, so
//! `crate::vm` implements [`Factory`] over `Machine::dial_engine` and a test
//! fake over a socketpair.

/// Where a wire host gets engines: one connection to a fresh, unattached
/// engine per call. A guest's is its machine; the desk never learns which.
pub trait Factory: Send + Sync {
    /// # Errors
    /// Returns the original typed factory cause when no engine could be made.
    fn engine(
        &self,
    ) -> Result<ral_core::protocol::channel::WireStream, ral_core::fact::EngineFactoryFailure>;

    /// Hears, at an agent's teardown, that its engine severed.
    fn lost(&self, _lost: &crate::agent::EngineLost) {}
}
