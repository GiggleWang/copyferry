//! What the status icon and the windows show, without drawing it.

pub mod history;
pub mod link;
pub mod overview;
pub mod settings;
pub mod transfer;
pub mod wording;

use copyferry_core::Result;
use copyferry_core::protocol::{Reply, Request};

/// Asks the core, directly or through the socket.
pub type Ask<'a> = &'a dyn Fn(Request) -> Result<Reply>;
