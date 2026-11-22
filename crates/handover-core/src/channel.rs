//! Deployment channel selection. Wire models remain identical across channels.
pub fn is_dev() -> bool {
    std::env::var_os("HANDOVER_CHANNEL").as_deref() == Some(std::ffi::OsStr::new("dev"))
}
pub fn application_id(stable: &'static str, dev: &'static str) -> &'static str {
    if is_dev() { dev } else { stable }
}
