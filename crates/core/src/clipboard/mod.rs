//! What the engine needs from a system clipboard.

use crate::Result;
use crate::content::{Content, Skip};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClipEvent {
    /// Something was copied. `app` identifies the program, when known.
    Copied {
        content: Content,
        app: Option<String>,
    },
    Skipped(Skip),
    Available,
    /// The clipboard cannot be read right now, and why.
    Unavailable(String),
}

pub trait Clipboard: Send {
    fn write(&self, c: &Content) -> Result<()>;
}

/// Keeps written content in memory, so tests never touch the real clipboard.
#[cfg(any(test, feature = "test-util"))]
#[derive(Clone, Default)]
pub struct FakeClipboard {
    pub written: std::sync::Arc<std::sync::Mutex<Vec<Content>>>,
}

#[cfg(any(test, feature = "test-util"))]
impl Clipboard for FakeClipboard {
    fn write(&self, c: &Content) -> Result<()> {
        self.written.lock().unwrap().push(c.clone());
        Ok(())
    }
}
