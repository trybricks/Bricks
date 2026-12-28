//! Project loading: the settings of the folder a session works in.

use crate::memory::long_term_memory;
use bricks_agent::BricksConfig;
use bricks_agent::control::{ProjectContext, ProjectLoader};
use bricks_agent::system_prompt::{SystemPromptOptions, build_system_prompt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Reads a project with the existing loaders: `BricksConfig::load`, the
/// long-term memory of its `.bricks/config.json`, the system prompt for its folder.
pub struct Projects {
    /// Whether a person can answer: decides the non-interactive prompt
    /// wording of the system prompt.
    interactive: bool,
    /// Whether the `memory` section of `.bricks/config.json` gives the project a
    /// memory (false for the desktop, whose memory is its own setting).
    project_memory: bool,
    /// Optional Bricks home override (tests).
    home: Option<PathBuf>,
}

impl Projects {
    pub fn new(interactive: bool) -> Self {
        Self {
            interactive,
            project_memory: true,
            home: None,
        }
    }

    /// Projects whose `memory` section is not read (left to whoever
    /// resolves the memory of each run).
    pub fn without_project_memory(mut self) -> Self {
        self.project_memory = false;
        self
    }

    /// Override the Bricks home directory (tests).
    pub fn with_home(mut self, home: PathBuf) -> Self {
        self.home = Some(home);
        self
    }
}

/// The names of the tools the session agent announces when the controller
/// builds it from the engine's tools (`bricks_tools::coding`): those,
/// `TodoWrite`, `UpdateFocus`, and the native sub-agent tools when `[agents] enabled`.
/// The prompt itself no longer relies on this list: its conditional
/// guidance follows the definitions each request really carries.
pub fn announced_tools(bricks: &BricksConfig) -> Vec<String> {
    let mut names: Vec<String> = bricks_tools::coding()
        .iter()
        .map(|t| t.name().to_string())
        .collect();
    names.push("TodoWrite".to_string());
    names.push("UpdateFocus".to_string());
    if bricks.agents.enabled && !names.iter().any(|n| n == "Agent") {
        names.extend(["Agent", "Managent", "Messagent"].map(String::from));
    }
    names
}

impl ProjectLoader for Projects {
    fn load(&self, wd: &Path) -> Result<ProjectContext, String> {
        let home = self.home.clone().unwrap_or_else(crate::paths::bricks_home);
        let bricks = BricksConfig::load_in_home(&home, wd);
        let memory = if self.project_memory {
            long_term_memory(wd)?
        } else {
            None
        };
        // Assembled for each request (tools announced, date, environment,
        // git, model, plan); the text here is the same prompt without a
        // request, for inspection.
        let options = SystemPromptOptions {
            is_non_interactive: !self.interactive,
            working_directory: Some(wd.display().to_string()),
            has_memory: memory.is_some(),
            has_auto_compact: true,
            ..Default::default()
        };
        let system = build_system_prompt(&SystemPromptOptions {
            tools_available: announced_tools(&bricks),
            ..options.clone()
        });
        let (long_term_memory, memory_space) = match memory {
            Some((m, space)) => (
                Some(m as Arc<dyn bricks_memory::LongTermMemory>),
                Some(space),
            ),
            None => (None, None),
        };
        Ok(ProjectContext {
            working_dir: wd.to_path_buf(),
            bricks,
            system_prompt: Some(system),
            prompt_options: Some(options),
            long_term_memory,
            memory_space,
            // The person's servers, and the project's once approved.
            mcp_servers: {
                let selection = crate::mcp::select(&home, Some(wd));
                for error in &selection.errors {
                    tracing::warn!("MCP configuration: {error}");
                }
                selection.active()
            },
            agent_profile_sources: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn announced_tools_follow_the_session_agent() {
        let mut b = BricksConfig::default();
        let names = announced_tools(&b);
        for t in ["Read", "CodeStats", "Agent", "Managent", "Messagent"] {
            assert!(names.iter().any(|n| n == t), "{t}");
        }
        b.agents.enabled = false;
        let names = announced_tools(&b);
        assert!(
            !names
                .iter()
                .any(|n| n.starts_with("Agent") || n == "Managent" || n == "Messagent")
        );
    }
}
