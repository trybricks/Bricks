# Providers

Configure models in `~/.bricks/config.json` (see `docs/providers.example.json`).

- Protocols: `chat_completions`, `responses`, `anthropic_messages`.
- Select a model as `provider_id/model_id`. Missing files or unknown IDs fail explicitly.
- API keys come from `api_key_env` or inline `api_key` and are always redacted.
- Edit in **Settings > Models**.
