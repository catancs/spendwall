use anyhow::Result;

pub fn version() -> Result<()> {
    println!("spendwall {}", env!("CARGO_PKG_VERSION"));
    Ok(())
}

pub fn init(_dir: &str)   -> Result<()> { unimplemented!("Task 39") }
pub fn start(_dir: &str)  -> Result<()> { unimplemented!("Task 40") }
pub fn stop(_dir: &str)   -> Result<()> { unimplemented!("Task 40") }
pub fn status(_dir: &str) -> Result<()> { unimplemented!("Task 41") }
pub fn panel(_dir: &str, _no_open: bool) -> Result<()> { unimplemented!("Task 42") }
pub fn doctor(_dir: &str) -> Result<()> { unimplemented!("Task 43") }
