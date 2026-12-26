//! Windows has no per-process limit on open handles that a service must raise.
pub(crate) fn configure() -> std::io::Result<()> {
    Ok(())
}
