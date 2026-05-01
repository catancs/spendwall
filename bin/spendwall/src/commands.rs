use anyhow::Result;
use spendwall_config::Config;
use std::path::PathBuf;

fn expand(p: &str) -> PathBuf {
    PathBuf::from(shellexpand::tilde(p).into_owned())
}

pub fn version() -> Result<()> {
    println!("spendwall {}", env!("CARGO_PKG_VERSION"));
    Ok(())
}

pub fn init(dir: &str) -> Result<()> {
    let dir = expand(dir);
    std::fs::create_dir_all(&dir)?;

    write_if_absent(&dir.join("config.toml"), &toml::to_string(&Config::default())?)?;
    write_if_absent(&dir.join("caps.toml"),    "# array of [[cap]] entries — see docs\n")?;
    write_if_absent(&dir.join("agents.toml"),  "# array of [[agent]] entries — see docs\n")?;
    write_if_absent(&dir.join("alerts.toml"),  "# array of [[channel]] entries — see docs\n")?;
    write_if_absent(&dir.join("auth.toml"),    "# bearer tokens + session secret\n")?;

    println!("Initialized {}", dir.display());
    Ok(())
}

fn write_if_absent(path: &std::path::Path, content: &str) -> Result<()> {
    if path.exists() { return Ok(()); }
    std::fs::write(path, content)?;
    Ok(())
}

pub fn start(_dir: &str)  -> Result<()> { unimplemented!("Task 40") }
pub fn stop(_dir: &str)   -> Result<()> { unimplemented!("Task 40") }
pub fn status(_dir: &str) -> Result<()> { unimplemented!("Task 41") }
pub fn panel(_dir: &str, _no_open: bool) -> Result<()> { unimplemented!("Task 42") }
pub fn doctor(_dir: &str) -> Result<()> { unimplemented!("Task 43") }
