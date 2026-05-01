pub const DEFAULT_PRICING_TOML: &str = r#"# Spendwall pricing table — cents per 1k tokens.
# These values are ESTIMATES as of plan-2 authoring; verify against current
# provider pricing. Hot-reloaded by the daemon — edits take effect instantly.

[[model]]
provider = "openai"
name = "gpt-4o"
input_cents_per_1k = 250
output_cents_per_1k = 1000

[[model]]
provider = "openai"
name = "gpt-4o-mini"
input_cents_per_1k = 15
output_cents_per_1k = 60

[[model]]
provider = "openai"
name = "gpt-4-turbo"
input_cents_per_1k = 1000
output_cents_per_1k = 3000

[[model]]
provider = "openai"
name = "o1-*"
input_cents_per_1k = 1500
output_cents_per_1k = 6000

[[model]]
provider = "anthropic"
name = "claude-3-5-sonnet-20241022"
input_cents_per_1k = 300
output_cents_per_1k = 1500

[[model]]
provider = "anthropic"
name = "claude-3-5-sonnet-*"
input_cents_per_1k = 300
output_cents_per_1k = 1500

[[model]]
provider = "anthropic"
name = "claude-3-5-haiku-*"
input_cents_per_1k = 80
output_cents_per_1k = 400

[[model]]
provider = "anthropic"
name = "claude-3-opus-*"
input_cents_per_1k = 1500
output_cents_per_1k = 7500

[[model]]
provider = "anthropic"
name = "claude-opus-4-*"
input_cents_per_1k = 1500
output_cents_per_1k = 7500

[[model]]
provider = "anthropic"
name = "claude-sonnet-4-*"
input_cents_per_1k = 300
output_cents_per_1k = 1500
"#;
