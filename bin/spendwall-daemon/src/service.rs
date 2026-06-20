//! Windows Service Control Manager (SCM) integration.
//!
//! When the daemon is started by the SCM (`sc start spendwall`), Windows hands
//! the process to a dispatcher that invokes `service_main` on a dedicated
//! thread. We register a control handler that maps `SERVICE_CONTROL_STOP` /
//! `SHUTDOWN` onto the daemon's existing [`ShutdownToken`], run the daemon to
//! completion, then report `SERVICE_STOPPED`. Console (non-service) runs keep
//! the Ctrl-C path in `shutdown::wait_for_signal` unchanged.
//!
//! Auto-detect: [`try_run_as_service`] calls the dispatcher; if the process was
//! NOT launched by the SCM (a normal console run), `StartServiceCtrlDispatcher`
//! fails with `ERROR_FAILED_SERVICE_CONTROLLER_CONNECT` (1063) and we return
//! `Ok(false)` so `main` falls through to the console path.
//!
//! DEFERRED: service install/uninstall/registration is intentionally NOT
//! implemented here. It needs an Administrator Windows host to validate and
//! there is no Windows test surface in this work. Register out-of-band, e.g.:
//! `sc create spendwall binPath= "C:\\path\\spendwall-daemon.exe" start= auto`.
//! The hook point for a future `--install`/`--uninstall` CLI is this module
//! (windows-service exposes `service_manager` for that).

use std::ffi::OsString;
use std::sync::OnceLock;
use std::time::Duration;

use windows_service::service::{
    ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::{define_windows_service, service_dispatcher};

const SERVICE_NAME: &str = "spendwall";
const SERVICE_TYPE: ServiceType = ServiceType::OWN_PROCESS;

// "The service process could not connect to the service controller." Returned
// by StartServiceCtrlDispatcher when the binary is run from a normal console
// rather than launched by the SCM — our signal to fall back to the console path.
const ERROR_FAILED_SERVICE_CONTROLLER_CONNECT: i32 = 1063;

/// The `--config-dir`, stashed before handing control to the SCM dispatcher:
/// the generated `service_main` has a fixed signature and cannot capture state.
static CONFIG_DIR: OnceLock<String> = OnceLock::new();

define_windows_service!(ffi_service_main, service_main);

/// Attempt to run under the SCM. Returns:
/// - `Ok(true)`  — launched by the SCM; the service has now stopped.
/// - `Ok(false)` — not launched by the SCM (normal console run); the caller
///   should fall through to the console path.
/// - `Err(_)`    — a genuine dispatcher error.
pub fn try_run_as_service(config_dir: &str) -> anyhow::Result<bool> {
    let _ = CONFIG_DIR.set(config_dir.to_string());
    match service_dispatcher::start(SERVICE_NAME, ffi_service_main) {
        Ok(()) => Ok(true),
        Err(windows_service::Error::Winapi(e))
            if e.raw_os_error() == Some(ERROR_FAILED_SERVICE_CONTROLLER_CONNECT) =>
        {
            Ok(false)
        }
        Err(e) => Err(anyhow::anyhow!("service dispatcher failed: {e}")),
    }
}

fn service_main(_args: Vec<OsString>) {
    if let Err(e) = run_service() {
        tracing::error!("spendwall service exited with error: {e:#}");
    }
}

fn run_service() -> anyhow::Result<()> {
    let dir_raw = CONFIG_DIR.get().cloned().unwrap_or_else(|| "~/.spendwall".to_string());
    let dir = std::path::PathBuf::from(shellexpand::tilde(&dir_raw).into_owned());
    std::fs::create_dir_all(&dir)?;

    // Same singleton as the console path: a second daemon must not start.
    let _guard = match crate::pid::acquire(&dir)? {
        crate::pid::Acquire::Acquired(g) => g,
        crate::pid::Acquire::AlreadyRunning(_) => return Ok(()),
    };

    let shutdown = crate::shutdown::ShutdownToken::new();
    let handler_token = shutdown.clone();
    let status_handle = service_control_handler::register(SERVICE_NAME, move |control| match control {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            handler_token.trigger();
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    })?;

    let set_state = |state: ServiceState, accept: ServiceControlAccept| {
        status_handle.set_service_status(ServiceStatus {
            service_type: SERVICE_TYPE,
            current_state: state,
            controls_accepted: accept,
            exit_code: ServiceExitCode::Win32(0),
            checkpoint: 0,
            wait_hint: Duration::default(),
            process_id: None,
        })
    };

    set_state(ServiceState::Running, ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN)?;

    // Run the daemon with no console signal handler — the SCM control handler
    // above is what triggers `shutdown` on STOP/SHUTDOWN.
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    let result = rt.block_on(crate::wire::run_with_shutdown(dir, shutdown));

    set_state(ServiceState::Stopped, ServiceControlAccept::empty())?;
    result
}
