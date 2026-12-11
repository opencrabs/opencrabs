//! Service Layer
//!
//! This module contains the business logic services that orchestrate
//! operations between the database layer and the application layer.

pub(crate) mod context;
pub mod file;
pub mod force_default;
pub mod message;
pub mod project;
pub mod project_match;
/// The project organizer's executor, shared by the window and `projects/*` (#3400).
pub mod project_screen;
pub mod remote_approval;
pub mod remote_turn;
pub mod session;
/// The Files card's listing, shared by the window and `session/files` (#3367).
pub mod session_files;
pub mod surface;

pub use context::{ServiceContext, ServiceManager};
pub use file::FileService;
pub use message::MessageService;
pub use project::ProjectService;
pub use session::SessionService;
