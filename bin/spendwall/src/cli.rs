use clap::{Parser, Subcommand};

#[derive(Parser, Debug)]
#[command(name = "spendwall", version, about = "Spendwall control plane")]
pub struct Cli {
    #[command(subcommand)]
    pub cmd: Command,
}

#[derive(Subcommand, Debug, PartialEq)]
pub enum Command {
    Init {
        #[arg(long, default_value = "~/.spendwall")]
        dir: String,
    },
    Start {
        #[arg(long, default_value = "~/.spendwall")]
        dir: String,
    },
    Stop {
        #[arg(long, default_value = "~/.spendwall")]
        dir: String,
    },
    Status {
        #[arg(long, default_value = "~/.spendwall")]
        dir: String,
    },
    Panel {
        #[arg(long, default_value = "~/.spendwall")]
        dir: String,
        #[arg(long, default_value_t = false)]
        no_open: bool,
    },
    Doctor {
        #[arg(long, default_value = "~/.spendwall")]
        dir: String,
    },
    Version,
}
