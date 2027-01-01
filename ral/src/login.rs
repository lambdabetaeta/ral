//! Adopt only changes made by the POSIX login profiles.

/// Windows has no such profiles.
///
/// # Safety
/// No other thread exists: this sets the process environment.
pub(crate) unsafe fn adopt_posix_profile() {
    #[cfg(unix)]
    for (name, value) in ral_core::host::login_env::changes().unwrap_or_else(|why| {
        ral_core::errln!(
            "ral: the login environment from /etc/profile and ~/.profile was not adopted: {why}; continuing with the environment ral was started with"
        );
        Vec::new()
    }) {
        // SAFETY: the caller guarantees exclusive process environment access.
        unsafe {
            match value {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
    }
}
