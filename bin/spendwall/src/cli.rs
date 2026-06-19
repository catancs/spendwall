use clap::{Parser, Subcommand, ValueEnum};

#[derive(Parser, Debug)]
#[command(name = "spendwall", version, about = "Spendwall control plane")]
pub struct Cli {
    #[command(subcommand)]
    pub cmd: Command,
}

#[derive(ValueEnum, Clone, Debug, PartialEq, Eq)]
pub enum LsBy {
    /// Group by resolved app label (peer-cred attribution).
    App,
    /// Group by `agent_id` from the SpendEvent.
    Agent,
}

#[derive(ValueEnum, Clone, Debug, PartialEq, Eq)]
pub enum LsSince {
    #[value(name = "1h")]
    OneHour,
    #[value(name = "1d")]
    OneDay,
    #[value(name = "7d")]
    SevenDays,
    #[value(name = "30d")]
    ThirtyDays,
}

impl LsSince {
    pub fn duration(&self) -> chrono::Duration {
        match self {
            LsSince::OneHour => chrono::Duration::hours(1),
            LsSince::OneDay => chrono::Duration::days(1),
            LsSince::SevenDays => chrono::Duration::days(7),
            LsSince::ThirtyDays => chrono::Duration::days(30),
        }
    }
}

#[derive(Subcommand, Debug, PartialEq)]
pub enum Command {
    Init {
        #[arg(long, env = "SPENDWALL_DIR", default_value = "~/.spendwall")]
        dir: String,
    },
    Start {
        #[arg(long, env = "SPENDWALL_DIR", default_value = "~/.spendwall")]
        dir: String,
        /// Run the daemon in the foreground with logs to stderr instead of
        /// double-forking. Useful for `spendwall start --foreground` during
        /// local debugging — interrupt with Ctrl-C to stop.
        #[arg(long, default_value_t = false)]
        foreground: bool,
    },
    Stop {
        #[arg(long, env = "SPENDWALL_DIR", default_value = "~/.spendwall")]
        dir: String,
    },
    Status {
        #[arg(long, env = "SPENDWALL_DIR", default_value = "~/.spendwall")]
        dir: String,
    },
    Panel {
        #[arg(long, env = "SPENDWALL_DIR", default_value = "~/.spendwall")]
        dir: String,
        #[arg(long, default_value_t = false)]
        no_open: bool,
    },
    Doctor {
        #[arg(long, env = "SPENDWALL_DIR", default_value = "~/.spendwall")]
        dir: String,
        /// Probe the local panel `/api/health` and exit 0 (ok) or 1 (unhealthy).
        /// Used as the container HEALTHCHECK; prints nothing but the verdict.
        #[arg(long, default_value_t = false)]
        health: bool,
    },
    /// List spend grouped by an axis (app, agent). Reads the audit DB
    /// directly — daemon need not be running. Output is a two-column
    /// table sorted by cost descending.
    Ls {
        #[arg(long, env = "SPENDWALL_DIR", default_value = "~/.spendwall")]
        dir: String,
        /// Grouping axis.
        #[arg(long, value_enum, default_value_t = LsBy::App)]
        by: LsBy,
        /// Look-back window.
        #[arg(long, value_enum, default_value_t = LsSince::OneDay)]
        since: LsSince,
        /// Maximum buckets to display.
        #[arg(long, default_value_t = 50)]
        limit: i64,
    },
    /// Manage daemon users (requires a running daemon).
    User {
        #[arg(long, env = "SPENDWALL_DIR", default_value = "~/.spendwall")]
        dir: String,
        #[command(subcommand)]
        action: UserAction,
    },
    /// Manage daemon sessions (requires a running daemon).
    Session {
        #[arg(long, env = "SPENDWALL_DIR", default_value = "~/.spendwall")]
        dir: String,
        #[command(subcommand)]
        action: SessionAction,
    },
    /// Manage spending caps in `caps.toml` (the daemon hot-reloads on save).
    Caps {
        #[arg(long, env = "SPENDWALL_DIR", default_value = "~/.spendwall")]
        dir: String,
        #[command(subcommand)]
        action: CapsAction,
    },
    /// Manage virtual keys in `auth.toml` (the daemon hot-reloads on save).
    Key {
        #[arg(long, env = "SPENDWALL_DIR", default_value = "~/.spendwall")]
        dir: String,
        #[command(subcommand)]
        action: KeyAction,
    },
    /// Seed a throwaway data dir with a realistic scenario and open the panel —
    /// a zero-config showcase of the dashboard (no API keys, no upstream calls).
    Demo {
        #[arg(long, env = "SPENDWALL_DIR", default_value = "~/.spendwall-demo")]
        dir: String,
        /// Start the daemon + panel but don't open a browser.
        #[arg(long, default_value_t = false)]
        no_open: bool,
        /// Seed only; print the launch commands instead of starting the daemon.
        #[arg(long, default_value_t = false)]
        no_panel: bool,
    },
    Version,
}

#[derive(clap::Subcommand, Debug, PartialEq)]
pub enum CapsAction {
    /// List configured caps.
    List,
    /// Add or replace a cap (matched by id).
    Add {
        #[arg(long)]
        id: String,
        /// Window: 1h / 1d / 7d / 30d (humanized duration).
        #[arg(long)]
        period: String,
        #[arg(long)]
        limit_cents: i64,
        /// alert | block | require_approval
        #[arg(long)]
        action: String,
        #[arg(long)]
        provider: Option<String>,
        #[arg(long)]
        agent: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        app: Option<String>,
    },
    /// Remove a cap by id.
    Rm { id: String },
}

#[derive(clap::Subcommand, Debug, PartialEq)]
pub enum KeyAction {
    /// List configured (named) virtual keys. Never prints tokens.
    List,
    /// Mint a new virtual key. The secret token is printed ONCE.
    Add {
        /// Stable key id (handle used for revoke/audit).
        id: String,
        /// Restrict the key to a provider (scope axis).
        #[arg(long)]
        scope_provider: Option<String>,
        /// Restrict the key to an agent_id (scope axis).
        #[arg(long)]
        scope_agent: Option<String>,
        /// Restrict the key to a model glob (scope axis).
        #[arg(long)]
        scope_model: Option<String>,
        /// Restrict the key to an app label (scope axis).
        #[arg(long)]
        scope_app: Option<String>,
        /// Per-key budget window: 1h / 1d / 7d / 30d (humanized duration).
        #[arg(long)]
        budget_period: Option<String>,
        /// Per-key budget limit, in cents.
        #[arg(long)]
        budget_limit_cents: Option<i64>,
        /// Per-key budget action: alert | block | require_approval.
        #[arg(long)]
        budget_action: Option<String>,
        /// Expiry timestamp (RFC3339, e.g. 2026-12-31T23:59:59Z).
        #[arg(long)]
        expires: Option<String>,
    },
    /// Revoke a key by id (soft delete; keeps audit history).
    Revoke { id: String },
}

#[derive(clap::Subcommand, Debug, PartialEq)]
pub enum UserAction {
    /// Create a new user (prompts for password interactively).
    Add { username: String },
    /// List all users.
    List,
    /// Change a user's password (prompts interactively).
    Passwd { username: String },
    /// Remove a user (refused if it is the last user).
    Rm { username: String },
}

#[derive(clap::Subcommand, Debug, PartialEq)]
pub enum SessionAction {
    /// List all active sessions.
    List,
    /// Revoke a session by its id.
    Revoke { id: String },
}
