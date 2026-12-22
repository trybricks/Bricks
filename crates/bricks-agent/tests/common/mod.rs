//! Shared helper: a configured provider pointed at an in-process test server.
//!
//! The key comes through `api_key_env` and an injected lookup, so no key —
//! not even a fake one — is written into a configuration fixture.

use bricks_provider::{ConfiguredProvider, ProviderRegistry};

pub mod follow;

/// A single-model provider speaking `protocol` (`chat_completions`,
/// `responses` or `anthropic_messages`) against `endpoint`.
/// `max_input_tokens` is the prompt budget the agent compacts against.
pub fn provider(endpoint: &str, protocol: &str, max_input_tokens: u64) -> ConfiguredProvider {
    let json = serde_json::json!({
        "schema_version": 1,
        "providers": [{
            "id": "test",
            "name": "Test server",
            "endpoint": endpoint,
            "protocol": protocol,
            "auth": "bearer",
            "api_key_env": "BRICKS_TEST_API_KEY",
            "models": [{
                "id": "m",
                "name": "Test model",
                "api_model": "test-model",
                "streaming": true,
                "limits": {
                    "max_input_tokens": max_input_tokens,
                    "max_output_tokens": 16384
                }
            }]
        }]
    })
    .to_string();
    ProviderRegistry::from_json_str(&json, "agent-test.json")
        .expect("test config is valid")
        .resolve("test/m")
        .expect("test model resolves")
        .provider()
        .api_key("test-key")
        .build()
        .expect("provider builds")
}

/// A Choose policy: `edit` sets its class effects and per-tool rules (the
/// classes start at the Ask effects).
#[allow(dead_code)]
pub fn choose(
    edit: impl FnOnce(&mut bricks_agent::permission::ChooseRules),
) -> bricks_agent::permission::SessionPolicy {
    use bricks_agent::permission::{PermissionMode, SessionPolicy};
    let mut policy = SessionPolicy::chosen(PermissionMode::Choose);
    edit(&mut policy.rules);
    policy
}

/// A Choose policy that allows exactly `tools`; the classes keep the Ask
/// effects (reads run, writes, commands and network are asked).
#[allow(dead_code)]
pub fn allow_tools(tools: &[&str]) -> bricks_agent::permission::SessionPolicy {
    use bricks_agent::permission::RuleEffect;
    choose(|rules| {
        for tool in tools {
            rules.tools.insert(tool.to_string(), RuleEffect::Can);
        }
    })
}

/// The default policy for new sessions, stored in `dir` (what a person chose
/// in the desktop or with the CLI). Pass it as `EngineConfig::permissions`.
#[allow(dead_code)]
pub fn default_store(
    dir: &std::path::Path,
    policy: &bricks_agent::permission::SessionPolicy,
) -> bricks_agent::permission::PermissionStore {
    let store =
        bricks_agent::permission::PermissionStore::new(dir.join("default-permissions.json"));
    store
        .set_default(policy)
        .expect("the default policy is written");
    store
}
