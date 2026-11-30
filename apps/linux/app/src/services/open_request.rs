pub use bookie_app_services::open_request::*;

#[derive(Debug, PartialEq, Eq)]
pub enum LaunchArgument {
    Path(std::path::PathBuf),
    Uri(String),
}
