//! System re-verify triggers for the shortcut layer.
//!
//! Registration is never guaranteed to stick: an OS update, a suspend
//! cycle, or a power event can silently drop listeners. The shortcut layer
//! exposes one self-healing entry point (`shortcut::verify_shortcuts`) and
//! this module feeds it backend-side triggers where a listener can die
//! without any frontend involvement:
//!
//! * **resume-from-suspend** — logind's `PrepareForSleep` (argument
//!   `true` = going to sleep). Devices are re-enumerated and listeners are
//!   re-armed by the OS on wake; evdev grabs and compositor binds do not
//!   always survive.
//! * **settings-changed** lives with the settings commands themselves (the
//!   change paths re-register bindings directly; the re-verify pass runs
//!   behind `change_*` where a whole re-scan is needed).
//!
//! The monitor is best-effort by design: no session bus, no login manager,
//! or a failed subscription only means no wake trigger — the frontend
//! focus/visibility triggers still cover the common "came back and it
//! doesn't work" path, and the Linux sink manager keeps its own compositor
//! health reconcile. Nothing here registers shortcuts; it only calls the
//! existing re-verify.

use log::{info, warn};
use tauri::AppHandle;

/// Which trigger asked for a re-verify (each call logs its reason).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyReason {
    /// The machine resumed from suspend (logind wake signal).
    Resume,
}

impl VerifyReason {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Resume => "resume",
        }
    }
}

/// Start the system-event re-verify monitors (Linux: logind suspend).
/// Called once during app setup; failures are logged and non-fatal.
pub fn start_reverify_monitors(app: &AppHandle) {
    #[cfg(target_os = "linux")]
    spawn_logind_sleep_monitor(app.clone());
    #[cfg(not(target_os = "linux"))]
    let _ = app;
}

/// Run the re-verify pass for a system trigger, mapping the reason.
pub(crate) fn run_reverify(app: &AppHandle, reason: VerifyReason) {
    match crate::shortcut::verify_shortcuts(app, reason.as_str()) {
        Ok(()) => info!(
            "shortcut re-verify ({}) completed: all bindings live",
            reason.as_str()
        ),
        Err(e) => warn!(
            "shortcut re-verify ({}) reported failures: {e}",
            reason.as_str()
        ),
    }
}

/// Watch logind's `PrepareForSleep` and re-verify on every wake.
///
/// The signal carries one boolean argument: `true` before suspend,
/// `false` after resume. Only the resume edge triggers work. The monitor
/// thread owns an async zbus connection driven through a small tokio
/// runtime (the ashpd stack already ships one); it exits quietly when the
/// connection or the proxy cannot be established.
#[cfg(target_os = "linux")]
fn spawn_logind_sleep_monitor(app: AppHandle) {
    let result = std::thread::Builder::new()
        .name("shortcut-reverify-logind".into())
        .spawn(move || {
            if let Err(e) = logind_sleep_monitor(app) {
                info!("logind sleep monitor not available: {e}");
            }
        });
    if let Err(e) = result {
        warn!("could not spawn logind sleep monitor: {e}");
    }
}

#[cfg(target_os = "linux")]
fn logind_sleep_monitor(app: AppHandle) -> Result<(), String> {
    use ashpd::zbus::proxy::Proxy;
    use futures_util::StreamExt;

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_io()
        .enable_time()
        .build()
        .map_err(|e| format!("tokio runtime: {e}"))?;

    runtime.block_on(async move {
        let connection = ashpd::zbus::Connection::system()
            .await
            .map_err(|e| e.to_string())?;
        let proxy = Proxy::new(
            &connection,
            "org.freedesktop.login1",
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
        )
        .await
        .map_err(|e| e.to_string())?;
        let mut signals = proxy
            .receive_signal("PrepareForSleep")
            .await
            .map_err(|e| e.to_string())?;
        info!("logind sleep monitor armed (PrepareForSleep)");
        while let Some(message) = signals.next().await {
            let going_to_sleep: bool = message.body().deserialize().unwrap_or(false);
            if !going_to_sleep {
                info!("system resumed from suspend; re-verifying shortcuts");
                run_reverify(&app, VerifyReason::Resume);
            }
        }
        Err("logind signal stream ended".to_string())
    })
}
