//! Tool primitives — low-level building blocks for agent tools.
//!
//! These are the foundational async functions that the 34 built-in tools
//! are built on. Use them directly to build custom tools with fine-grained control.
//!
//! ```rust,ignore
//! use bricks_tools::tool_primitives::{fs, diff, search};
//!
//! // Read a file with line numbers
//! let content = fs::read_file(path, 0, 100).await?;
//!
//! // Produce a unified diff
//! let patch = diff::unified_diff(&old_text, &new_text, 3);
//!
//! // Search files
//! let matches = search::grep("TODO", path, Default::default()).await?;
//! ```

pub mod bash_safety;
pub mod diff;
pub mod fs;
pub mod lexical;
pub mod replace;
pub mod search;
