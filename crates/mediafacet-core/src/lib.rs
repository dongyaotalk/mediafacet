//! The dependency-free core of MediaFacet.

/// Version of this build, inherited from the workspace manifest.
///
/// ```
/// assert_eq!(mediafacet_core::VERSION, env!("CARGO_PKG_VERSION"));
/// ```
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::VERSION;

    #[test]
    fn version_matches_cargo_components() {
        let mut expected = format!(
            "{}.{}.{}",
            env!("CARGO_PKG_VERSION_MAJOR"),
            env!("CARGO_PKG_VERSION_MINOR"),
            env!("CARGO_PKG_VERSION_PATCH"),
        );
        let pre = env!("CARGO_PKG_VERSION_PRE");
        if !pre.is_empty() {
            expected.push('-');
            expected.push_str(pre);
        }
        assert_eq!(VERSION, expected);
    }
}
