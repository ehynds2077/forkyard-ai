//! One session: starting or importing it, what it is doing, its checkout, and the actions
//! in its menu. `app::panes` lays out its tabs, and each tab has a module of its
//! own.
pub mod activity;
pub mod form;
pub mod git;
pub mod import;
pub mod management;
pub mod model_picker;
