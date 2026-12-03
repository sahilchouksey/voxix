//! `voxix serve` — headless authenticated service daemon (SDK plan §3/§12 M1).
//!
//! Runs entirely without Tauri app initialization. `main.rs` dispatches
//! `serve` before constructing `tauri::Builder`; this module creates the
//! multithread Tokio runtime, builds the engine adapter over the existing
//! managers via the extracted RuntimeContext, runs Axum, and handles
//! SIGINT/SIGTERM with an owned-removal shutdown ladder.

pub mod api;
pub mod audio;
pub mod audio_record;
pub mod auth;
pub mod batch;
pub mod chunk;
pub mod config;
pub mod discovery;
pub mod embed;
pub mod engine;
pub mod history;
pub mod inproc;
pub mod lock;
pub mod models;
pub mod notify;
#[cfg(feature = "service-opus")]
pub mod opus;
pub mod routes;
pub mod state;
pub mod ws;

use crate::cli::TokenStdoutMode;
use crate::managers::model::ModelManager;
use crate::managers::transcription::TranscriptionManager;
use crate::runtime_context::RuntimeContext;
use crate::service::auth::{EmbeddedToken, TokenStore};
use crate::service::config::{from_options, ServeOptions, ServiceConfig, ServiceMode};
use crate::service::discovery::DiscoveryDocument;
use crate::service::engine::{EngineRuntime, ManagersEngine};
use crate::service::state::ServiceState;
use std::io::IsTerminal;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Arc;

pub const EXIT_OK: i32 = 0;
pub const EXIT_INTERNAL: i32 = 1;
pub const EXIT_POLICY: i32 = 65;
pub const EXIT_USAGE: i32 = 2;
/// BSD ex-style contention exit used by the advisory lock and discovery
/// refusal paths (§3.2 / §15 G2).
pub const EXIT_LOCK_HELD: i32 = 73;

/// Grace period: pending requests settle before the embedded child exits on
/// stdin EOF (SDK plan §15 G1.1).
pub const EMBED_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// Integration tests drive admission/lease semantics against the full stack
/// by opting into the deterministic adapter (no model artifacts in CI).
fn use_test_engine() -> bool {
    matches!(
        std::env::var("VOXIX_SERVICE_TEST_ENGINE").as_deref(),
        Ok("1")
    )
}

/// Build the service-owned stream-text bus ("one engine" partials → active WS
/// session attribution; SDK plan §3.1 service-owned channels).
pub fn stream_text_bus() -> (
    tokio::sync::broadcast::Sender<crate::service::engine::StreamTextFrame>,
    tokio::sync::broadcast::Receiver<crate::service::engine::StreamTextFrame>,
) {
    tokio::sync::broadcast::channel(64)
}

/// Production engine adapter plus the concrete manager handle the shutdown
/// ladder needs to unload a loaded engine before process exit, and the
/// service-owned stream-text bus the state must share.
pub struct EngineBundle {
    pub engine: Arc<dyn EngineRuntime>,
    pub transcription: Option<Arc<TranscriptionManager>>,
    pub stream_text: tokio::sync::broadcast::Sender<crate::service::engine::StreamTextFrame>,
}

pub fn build_engine(
    cfg: &ServiceConfig,
    text_bus: tokio::sync::broadcast::Sender<crate::service::engine::StreamTextFrame>,
) -> Result<EngineBundle, String> {
    if use_test_engine() {
        return Ok(EngineBundle {
            engine: Arc::new(engine::TestEngine::new(text_bus.clone())) as Arc<dyn EngineRuntime>,
            transcription: None,
            stream_text: text_bus,
        });
    }

    // The daemon's managers report partials through the runtime-context event
    // sink; the sink forwards them onto the service broadcast bus, attribute
    // to the active session by the WS layer (§6 partial flow).
    let tx = text_bus.clone();
    let ctx = Arc::new(RuntimeContext::file_with_sink(
        cfg.data_dir.clone(),
        None,
        Arc::new(move |event: crate::runtime_context::DomainEvent| {
            if let crate::runtime_context::DomainEvent::StreamText {
                committed,
                tentative,
            } = event
            {
                let _ = tx.send(crate::service::engine::StreamTextFrame {
                    committed,
                    tentative,
                });
            }
        }),
    ));
    let model_manager = Arc::new(
        ModelManager::with_context(ctx.clone())
            .map_err(|e| format!("model manager init failed: {e}"))?,
    );
    let transcription_manager = Arc::new(
        TranscriptionManager::with_context(ctx.clone(), model_manager.clone())
            .map_err(|e| format!("transcription manager init failed: {e}"))?,
    );

    // Reuse — do not fork — the backend/accelerator initialization the GUI
    // path performs.
    crate::managers::transcription::init_transcribe_backend();
    crate::managers::transcription::apply_accelerator_settings(&ctx.settings());

    let engine: Arc<dyn EngineRuntime> = Arc::new(ManagersEngine::new(
        ctx,
        model_manager,
        transcription_manager.clone(),
    ));
    Ok(EngineBundle {
        engine,
        transcription: Some(transcription_manager),
        stream_text: text_bus,
    })
}

/// Bind the configured address; port `0` resolves to the ephemeral port.
/// When `cfg.bind_is_default` is true and the port is already in use,
/// falls back to an OS-assigned loopback port so the daemon stays alive
/// while something else (e.g. a local SOCKS proxy) holds the default port.
/// The actual port is published in `discovery.json` so the GUI always finds it.
/// Explicit `--bind` is never silently changed.
pub async fn bind_listener(cfg: &ServiceConfig) -> Result<tokio::net::TcpListener, String> {
    let addr: std::net::SocketAddr = cfg
        .bind
        .parse()
        .map_err(|e| format!("invalid --bind '{}': {e}", cfg.bind))?;
    match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => Ok(l),
        Err(e) if cfg.bind_is_default && e.kind() == std::io::ErrorKind::AddrInUse => {
            let fallback = std::net::SocketAddr::new(addr.ip(), 0);
            eprintln!(
                "warning: {addr} is already in use ({e}); \
falling back to an ephemeral loopback port — discovery.json will carry the actual port"
            );
            tokio::net::TcpListener::bind(fallback)
                .await
                .map_err(|e2| format!("failed to bind fallback {fallback}: {e2}"))
        }
        Err(e) => Err(format!("failed to bind {addr}: {e}")),
    }
}

/// SIGINT/SIGTERM shutdown trigger (Unix).
#[cfg(unix)]
pub async fn terminate_signal() {
    use tokio::signal::unix::{signal, SignalKind};
    let mut sigint = signal(SignalKind::interrupt()).expect("SIGINT handler");
    let mut sigterm = signal(SignalKind::terminate()).expect("SIGTERM handler");
    tokio::select! {
        _ = sigint.recv() => {}
        _ = sigterm.recv() => {}
    }
}

/// CTRL+C shutdown trigger (Windows).
#[cfg(windows)]
pub async fn terminate_signal() {
    let mut ctrl_c = tokio::signal::windows::ctrl_c().expect("CTRL+C handler");
    ctrl_c.recv().await;
}

/// Standalone daemon lifecycle: token storage/disclosure, instance lock,
/// discovery refusal/publish, Axum serve, graceful shutdown ladder with
/// owned removal. Returns a process exit code.
pub async fn serve_standalone(
    cfg: ServiceConfig,
    state_dir: PathBuf,
    bundle: EngineBundle,
    token_stdout: TokenStdoutMode,
) -> i32 {
    let token_store = TokenStore::new(&state_dir);
    let first_run_token = token_store.ensure_record().ok().flatten();
    if let Some(token) = first_run_token {
        match token_stdout {
            TokenStdoutMode::Always => println!("{token}"),
            TokenStdoutMode::Auto => {
                if std::io::stderr().is_terminal() {
                    eprintln!("Service token (first start; stored only as a verifier hash):");
                    eprintln!("{token}");
                }
            }
            TokenStdoutMode::Never => {}
        }
    }
    let verifier = match token_store.load_record() {
        Ok(Some(record)) => Some(record.verifier),
        Ok(None) => None,
        Err(e) => {
            eprintln!("error: token store unreadable: {e}");
            return EXIT_INTERNAL;
        }
    };
    let Some(verifier) = verifier else {
        eprintln!("error: no auth token on record after first-run initialization");
        return EXIT_INTERNAL;
    };

    let server_lock = match crate::service::lock::acquire(&state_dir) {
        Ok(server_lock) => server_lock,
        Err(e) => {
            eprintln!("error: {e}");
            return EXIT_LOCK_HELD;
        }
    };

    let listener = match bind_listener(&cfg).await {
        Ok(listener) => listener,
        Err(e) => {
            drop(server_lock);
            eprintln!("error: {e}");
            return EXIT_INTERNAL;
        }
    };

    let state = Arc::new(ServiceState::new(
        cfg.clone(),
        bundle.engine,
        Some(verifier.clone()),
        None,
        bundle.stream_text,
    ));
    // In-process (GUI) clients hit loopback. A local proxy/tool squatting
    // 127.0.0.1:47832 would win the more-specific v4 bind and reset the
    // GUI's requests, even though this daemon is healthy. A second loopback
    // bind on IPv6 gives the GUI a squatter-proof endpoint. Non-fatal.
    {
        let state_v6 = Arc::clone(&state);
        let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
        match tokio::net::TcpListener::bind(std::net::SocketAddr::from((
            std::net::Ipv6Addr::LOCALHOST,
            port,
        )))
        .await
        {
            Ok(v6) => {
                eprintln!("voxix serve also listening on [::1]:{port} (in-process endpoint)");
                tokio::spawn(async move {
                    if let Err(e) = axum::serve(v6, routes::router(state_v6)).await {
                        eprintln!("error: IPv6 loopback listener ended: {e}");
                    }
                });
            }
            Err(e) => {
                eprintln!("warning: IPv6 loopback [::1]:{port} bind failed: {e}; GUI will fall back to 127.0.0.1")
            }
        }
    }
    let fingerprint: String = verifier.chars().take(32).collect();
    if let Err(e) = discovery::publish(
        &state_dir,
        &DiscoveryDocument {
            port: listener.local_addr().map(|a| a.port()).unwrap_or(0),
            pid: std::process::id(),
            protocol_version: crate::service::discovery::PROTOCOL_VERSION,
            token_fingerprint: fingerprint,
        },
    ) {
        drop(server_lock);
        eprintln!("error: discovery publish failed: {e}");
        return EXIT_INTERNAL;
    }
    eprintln!(
        "voxix serve listening on {} (pid {})",
        listener
            .local_addr()
            .map(|a| a.to_string())
            .unwrap_or_else(|_| cfg.bind.clone()),
        std::process::id()
    );

    // `Type=notify` readiness: the API answers (and discovery is published)
    // before we signal READY=1; systemd holds dependents until then.
    let _ = notify::sd_notify("READY=1");

    let result = axum::serve(listener, routes::router(state))
        .with_graceful_shutdown(async { terminate_signal().await })
        .await;

    let _ = notify::sd_notify("STOPPING=1");

    // Graceful shutdown ladder: owned removal (compare-then-delete), then
    // explicit engine unload (the loaded-model teardown guard).
    let _ = discovery::remove_owned(&state_dir, std::process::id());
    if let Some(tm) = bundle.transcription {
        let _ = tm.unload_model();
    }
    drop(server_lock);
    match result {
        Ok(()) => EXIT_OK,
        Err(e) => {
            eprintln!("error: server error: {e}");
            EXIT_INTERNAL
        }
    }
}

/// Stderr sink for the daemon's `log` facade. The GUI-spawned daemon has
/// its stderr piped and each line re-logged by the GUI's pump
/// (`auto_start serve: {line}`), so a record must stay one line and carry
/// its own level — the pump re-tags every forwarded line DEBUG. The
/// `[time][target][LEVEL] message` shape matches the GUI's own records so
/// daemon lines read natively inside `voxix.log`; under systemd the same
/// lines land in the journal.
struct StderrLogger;

impl log::Log for StderrLogger {
    // Gating lives in the wrapping `FilteredLog` (and the crate-wide
    // `max_level` the `log!` macros check first); this sink only writes.
    fn enabled(&self, _metadata: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &log::Record<'_>) {
        let message = format!("{}", record.args());
        // Fold embedded newlines so one record stays one pumped line.
        let folded = message.replace('\n', "\n  ");
        let line = format!(
            "[{}][{}][{}] {}\n",
            chrono::Local::now().format("%Y-%m-%d][%H:%M:%S"),
            record.target(),
            record.level(),
            folded
        );
        // Stderr is shared by every worker thread; one locked write keeps
        // records from interleaving.
        let stderr = std::io::stderr();
        let mut handle = stderr.lock();
        let _ = handle.write_all(line.as_bytes());
        let _ = handle.flush();
    }

    fn flush(&self) {
        let _ = std::io::stderr().flush();
    }
}

/// The `log::Level` a forwarded daemon stderr line carries, for the GUI's
/// pump so a daemon ERROR reaches `voxix.log` as ERROR. The daemon's
/// `StderrLogger` writes `[time][target][LEVEL] message`; the level is the
/// LAST bracketed field before the first space (the target never contains
/// `]`, and the message starts after the tag). Lines that are not records
/// — `eprintln!`s from the daemon, folded continuation lines — have no tag
/// and fall back to `Debug`, the level the pump used for everything before
/// (C1D2 review F2).
pub(crate) fn forwarded_level(line: &str) -> log::Level {
    // `[ts][ts][target][LEVEL] msg` → take up to the first `] ` and look
    // at the final `[...]` group.
    let Some((head, _rest)) = line.split_once("] ") else {
        return log::Level::Debug;
    };
    let Some((_before, last)) = head.rsplit_once('[') else {
        return log::Level::Debug;
    };
    // The tag is only a tag when everything before it is also
    // bracket-structured (a record shape), so a message that merely
    // contains "[ERROR]" is not mistaken for one.
    if !_before.is_empty() && !_before.starts_with('[') {
        return log::Level::Debug;
    }
    match last {
        "ERROR" => log::Level::Error,
        "WARN" => log::Level::Warn,
        "INFO" => log::Level::Info,
        "DEBUG" => log::Level::Debug,
        "TRACE" => log::Level::Trace,
        _ => log::Level::Debug,
    }
}

/// Whether a parsed `RUST_LOG` spec contains NO level directive at all.
/// `env_filter` accepts a bare non-level token (`RUST_LOG=eror`) as a
/// MODULE directive at trace: it parses, `max_level` is TRACE, and no
/// directive matches `service::*` — the daemon goes totally silent with
/// no diagnostic (C1D2 review F1). A spec has a level directive when any
/// comma-separated part is a bare level or ends in `=<level>`.
pub(crate) fn rust_log_has_no_level_directive(spec: &str) -> bool {
    let is_level = |token: &str| {
        matches!(
            token.trim().to_ascii_lowercase().as_str(),
            "off" | "error" | "warn" | "info" | "debug" | "trace"
        )
    };
    let has_level = spec.split(',').any(|part| {
        let part = part.trim();
        match part.split_once('=') {
            // `target=level`: a level directive (a target filter).
            Some((_, level)) => is_level(level),
            // A bare level (a crate-wide directive); empty parts are not.
            None => is_level(part),
        }
    });
    !has_level
}

/// Forward one daemon stderr line into the GUI's log at the level the
/// daemon gave it (see [`forwarded_level`]). Shared by both pumps (the
/// auto-start path in `lib.rs` and the in-app restart in
/// `commands/service.rs`) so the two cannot drift.
pub(crate) fn log_forwarded_daemon_line(prefix: &str, line: &str) {
    let level = forwarded_level(line);
    log::log!(level, "{prefix}: {line}");
}

#[cfg(test)]
mod stderr_logger_tests {
    use super::*;
    // `log`/`flush` are `log::Log` trait methods; bring the trait into scope
    // so the sink can be driven directly without a global logger.
    use log::Log as _;

    fn record(level: log::Level) -> log::Record<'static> {
        log::Record::builder()
            .level(level)
            .target("service::batch")
            .args(format_args!("job x engine failure"))
            .build()
    }

    /// The `env_filter` layer is what gates records (it is what
    /// `init_daemon_logger` installs). An Error site — the `batch.rs` BUG2
    /// line, the worker-panic line, the engine download failures — must
    /// pass even at the Error floor; a Debug record must not pass at Warn.
    /// Pure: touches no global logger state, so it cannot race other tests.
    #[test]
    fn filter_passes_error_sites_at_every_level() {
        let error_only = env_filter::Builder::new()
            .filter_level(log::LevelFilter::Error)
            .build();
        assert!(error_only.matches(&record(log::Level::Error)));
        assert!(!error_only.matches(&record(log::Level::Warn)));

        let warn = env_filter::Builder::new()
            .filter_level(log::LevelFilter::Warn)
            .build();
        assert!(warn.matches(&record(log::Level::Warn)));
        assert!(warn.matches(&record(log::Level::Error)));
        assert!(!warn.matches(&record(log::Level::Debug)));
    }

    /// `RUST_LOG=service::batch=debug` targets the explicit `target:` those
    /// sites use, not the module path — confirm a per-target directive
    /// reaches them.
    #[test]
    fn filter_honors_rust_log_target_directives() {
        let mut builder = env_filter::Builder::new();
        builder
            .try_parse("warn,service::batch=debug")
            .expect("valid RUST_LOG spec");
        let filter = builder.build();
        let batch_debug = log::Record::builder()
            .level(log::Level::Debug)
            .target("service::batch")
            .args(format_args!("stage"))
            .build();
        let engine_debug = log::Record::builder()
            .level(log::Level::Debug)
            .target("service::engine")
            .args(format_args!("stage"))
            .build();
        assert!(filter.matches(&batch_debug));
        assert!(!filter.matches(&engine_debug));
    }

    /// The daemon filter shares the GUI's default noise directives: the
    /// `ort::lifetime` TRACE firehose is silenced unless the user's RUST_LOG
    /// explicitly re-enables it. Built exactly as `build_daemon_filter` does
    /// (defaults first, then the spec), without touching the env.
    #[test]
    fn daemon_filter_silences_ort_lifetime_by_default_and_honors_rust_log() {
        let ort_trace = log::Record::builder()
            .level(log::Level::Trace)
            .target("ort::lifetime")
            .args(format_args!("+NEW Value"))
            .build();
        let svc_info = log::Record::builder()
            .level(log::Level::Info)
            .target("service::engine")
            .args(format_args!("ready"))
            .build();

        let quiet = crate::build_filter_for(None, log::LevelFilter::Trace);
        assert!(!quiet.matches(&ort_trace), "off by default");
        assert!(quiet.matches(&svc_info), "other targets unaffected");

        let loud =
            crate::build_filter_for(Some("trace,ort::lifetime=trace"), log::LevelFilter::Info);
        assert!(loud.matches(&ort_trace), "RUST_LOG overrides the default");
    }

    /// The sink must never panic the worker thread a `log::error!` fires
    /// on, and a record with an embedded newline stays one pumped line
    /// (folded, so the GUI's line-based pump keeps the level tag attached).
    #[test]
    fn log_never_panics_and_folds_multiline_records() {
        let logger = StderrLogger;
        let multi = log::Record::builder()
            .level(log::Level::Error)
            .target("service::engine")
            .args(format_args!("managed download failed:\ncaused by: io"))
            .build();
        // Exercises the format+write path; assert on the fold directly since
        // stderr is not capturable here without redirecting fd 2.
        let folded = format!("{}", multi.args()).replace('\n', "\n  ");
        assert_eq!(folded, "managed download failed:\n  caused by: io");
        logger.log(&multi);
        logger.flush();
    }

    // ------------------------------------------------------------------
    // C1D2 review F1/F2.
    // ------------------------------------------------------------------

    /// C1D2 F2: a forwarded daemon line must keep the level the daemon
    /// gave it. The GUI pump re-tagged every line DEBUG, so at Log Level
    /// Info every daemon ERROR vanished from `voxix.log`.
    #[test]
    fn forwarded_level_parses_the_daemon_tag() {
        let line = |level: &str| {
            format!("[2026-12-02][18:40:01][service::batch][{level}] job x engine failure")
        };
        assert_eq!(forwarded_level(&line("ERROR")), log::Level::Error);
        assert_eq!(forwarded_level(&line("WARN")), log::Level::Warn);
        assert_eq!(forwarded_level(&line("INFO")), log::Level::Info);
        assert_eq!(forwarded_level(&line("DEBUG")), log::Level::Debug);
        assert_eq!(forwarded_level(&line("TRACE")), log::Level::Trace);
        // Non-record lines (eprintln! from the daemon, continuation lines)
        // fall back to the level the pump used before: debug.
        assert_eq!(
            forwarded_level("warning: ignoring invalid RUST_LOG"),
            log::Level::Debug
        );
        assert_eq!(forwarded_level(""), log::Level::Debug);
        // The tag must be the record's bracketed field, not a word in the
        // message: a user string containing "ERROR" stays debug.
        assert_eq!(
            forwarded_level("[2026-12-02][18:40:01][service::ws][INFO] ws said: ERROR to client"),
            log::Level::Info
        );
    }

    /// C1D2 F1: `RUST_LOG=<bare non-level token>` (a typo like `eror`) is
    /// accepted by `env_filter` as a MODULE directive at trace, so nothing
    /// in `service::*` matches and the daemon goes totally silent with no
    /// diagnostic. The spec must be recognised so a warning can be printed.
    #[test]
    fn rust_log_without_a_level_directive_is_detected() {
        // THE TRAP: parses fine, silences everything.
        assert!(rust_log_has_no_level_directive("eror"));
        assert!(rust_log_has_no_level_directive("service"));
        assert!(rust_log_has_no_level_directive("service,voxix_app_lib"));
        // A bare level anywhere is a level directive.
        assert!(!rust_log_has_no_level_directive("debug"));
        assert!(!rust_log_has_no_level_directive("warn,service::batch"));
        assert!(!rust_log_has_no_level_directive(
            "service::batch=debug,info"
        ));
        assert!(!rust_log_has_no_level_directive(
            "voxix_app_lib=trace,error"
        ));
        // A `target=level` filter IS a level directive: the user chose to
        // scope one target and accepts the default for the rest. Not a typo.
        assert!(!rust_log_has_no_level_directive("service::batch=debug"));
        assert!(!rust_log_has_no_level_directive(
            "service::batch=debug,warn"
        ));
        // `off` is a level directive too (a deliberate "silence all").
        assert!(!rust_log_has_no_level_directive("off"));
        assert!(!rust_log_has_no_level_directive("service=off"));
        // Case and surrounding space are tolerated, as env_filter does:
        // a level in any case is still a level; a typo in any case is not.
        assert!(!rust_log_has_no_level_directive(" INFO "));
        assert!(!rust_log_has_no_level_directive(" ErRoR "));
        assert!(rust_log_has_no_level_directive(" ErOr "));
        // Whitespace-only is handled upstream as "unset"; it carries no
        // level either way, so the predicate is trivially true.
        assert!(rust_log_has_no_level_directive("   "));
    }
}

/// Same contract as the GUI's `build_console_filter()` (lib.rs): `RUST_LOG`
/// wins when set, an invalid spec falls back to info, otherwise the level
/// comes from the user's Log Level setting — the GUI applies that setting
/// to its file target, which is exactly where the daemon's stderr lines end
/// up once the pump forwards them. `data_dir` is the resolved service data
/// directory, so the daemon reads the same settings file its engine will;
/// unreadable settings fall back to info.
fn build_daemon_filter(data_dir: &std::path::Path) -> env_filter::Filter {
    let mut builder = env_filter::Builder::new();
    // Default noise silencing first, so the user's RUST_LOG can override it.
    crate::apply_quiet_log_targets(&mut builder);

    match std::env::var("RUST_LOG") {
        Ok(spec) if !spec.trim().is_empty() => {
            if builder.try_parse(&spec).is_err() {
                eprintln!(
                    "warning: ignoring invalid RUST_LOG value '{spec}'. Falling back to info-level logging"
                );
                builder.filter_level(log::LevelFilter::Info);
            } else if rust_log_has_no_level_directive(&spec) {
                // The spec parsed, but as module-only directives: every
                // target NOT named in it is filtered out, and `service::*`
                // never is — so this is a silent daemon, not a filtered
                // one. Say so on stderr (the only channel that exists
                // before the logger installs).
                eprintln!(
                    "warning: RUST_LOG '{spec}' names no log level (e.g. `info` or \
                     `service::batch=debug`); module-only directives silence every other \
                     target, including service::*. Add a bare level, e.g. RUST_LOG='{spec},info'."
                );
            }
        }
        _ => {
            // Same conversion chain the GUI uses for FILE_LOG_LEVEL.
            let level = crate::settings::file_settings::load(
                &data_dir.join(crate::settings::SETTINGS_STORE_PATH),
            )
            .map(|settings| {
                log::Level::from(tauri_plugin_log::LogLevel::from(settings.log_level))
                    .to_level_filter()
            })
            .unwrap_or(log::LevelFilter::Info);
            builder.filter_level(level);
        }
    }

    builder.build()
}

/// Install the daemon's logger. Must run before any service code: every
/// per-request failure path (`batch.rs`, `engine.rs`, `models.rs`, `ws.rs`)
/// reports through `log::`, and without a backend those records are
/// dropped. Idempotent — a second call keeps the first logger rather than
/// aborting.
fn init_daemon_logger(data_dir: &std::path::Path) {
    let filter = build_daemon_filter(data_dir);
    let max_level = filter.filter();
    let logger = env_filter::FilteredLog::new(StderrLogger, filter);
    match log::set_boxed_logger(Box::new(logger)) {
        Ok(()) => log::set_max_level(max_level),
        Err(_) => {}
    }
}

/// Entry point from main.rs: returns a process exit code. The function never
/// initializes Tauri/Wry/GTK, windows, tray, overlay, cpal, shortcuts,
/// Enigo, secure-input monitoring, paste, updater, or autostart.
pub fn run_serve_cli(options: ServeOptions) -> i32 {
    // Portable mode detection must run before the data directory resolves.
    crate::portable::init();

    let cfg = match from_options(options) {
        Ok(cfg) => cfg,
        Err(e) => {
            eprintln!("error: {e}");
            return EXIT_USAGE;
        }
    };

    // Before the engine and its managers exist: they log from construction.
    init_daemon_logger(&cfg.data_dir);

    // Process-policy gate (§15 G8): refuse a background-throttled service.
    if let Err(e) = notify::check_self_policy() {
        eprintln!("error: {e}");
        return EXIT_POLICY;
    }

    let state_dir = match cfg.state_dir() {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("error: {e}");
            return EXIT_INTERNAL;
        }
    };

    let text_bus = stream_text_bus();
    let engine_bundle = match build_engine(&cfg, text_bus.0.clone()) {
        Ok(bundle) => bundle,
        Err(e) => {
            eprintln!("error: {e}");
            return EXIT_INTERNAL;
        }
    };

    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("error: tokio runtime build failed: {e}");
            return EXIT_INTERNAL;
        }
    };

    match cfg.mode.clone() {
        ServiceMode::Standalone => {
            let token_stdout = cfg.token_stdout;
            rt.block_on(serve_standalone(
                cfg,
                state_dir,
                engine_bundle,
                token_stdout,
            ))
        }
        ServiceMode::Embedded => {
            let cfg_embed = cfg.clone();
            let minted = match EmbeddedToken::mint() {
                Ok(minted) => minted,
                Err(e) => {
                    eprintln!("error: embedded token mint failed: {e}");
                    return EXIT_INTERNAL;
                }
            };
            let transcription = engine_bundle.transcription.clone();
            let exit = rt.block_on(async move {
                let listener = match bind_listener(&cfg_embed).await {
                    Ok(listener) => listener,
                    Err(e) => {
                        eprintln!("error: {e}");
                        return EXIT_INTERNAL;
                    }
                };
                let state = Arc::new(ServiceState::new(
                    cfg_embed,
                    engine_bundle.engine,
                    Some(minted.record.verifier.clone()),
                    Some(minted.plaintext.clone()),
                    engine_bundle.stream_text,
                ));
                embed::serve_embedded(listener, state).await
            });
            if let Some(tm) = transcription {
                let _ = tm.unload_model();
            }
            exit
        }
    }
}
