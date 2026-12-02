#![recursion_limit = "256"]
pub mod chart_source;
pub mod core_bridge;
pub mod counts;
pub mod csv_delimiter;
pub mod detail;
pub mod display_prefs;
pub mod edit;
pub mod export_limit;
pub mod font_settings;
pub mod image_preview;
pub mod keymap;
pub mod live;
pub mod messages;
pub mod model;
pub mod net_check;
pub mod palette;
pub mod preview;
pub mod pubsub_view;
pub mod save_check;
pub mod selection;
pub mod shell;
pub mod source;
pub mod status_view;
pub mod streamed_source;
pub mod theme;
pub mod type_colors;

#[cfg(test)]
mod core_bridge_tests;
#[cfg(test)]
mod edit_tests;
#[cfg(test)]
mod model_tests;
#[cfg(test)]
mod selection_tests;

pub mod window_geometry;
