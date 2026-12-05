// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "tests/lazy_logging.rs"
// ============================================================================
//! The lazy logging entry points of `ErrorManager`: `would_log` and the four `log_*_with` forms.
//!
//! The eager form (`log_info(&format!(..))`) builds its message before the manager looks at the
//! enabled flag or the level filter. These tests pin that the lazy forms build the message only
//! when the line would be written, and that the line they write is the line the eager form writes.

use dixscript::Compiler::AST::DebugMode;
use dixscript::Compiler::Core::Config::OperationalSettings;
use dixscript::ErrorManager::ErrorManager;
use dixscript::Utilities::mid_logger::LogLevel;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

const LEVELS: [LogLevel; 4] = [LogLevel::Debug, LogLevel::Info, LogLevel::Warning, LogLevel::Error];

/// Runs the lazy form for `level` and returns how many times the closure ran.
fn run_lazy(manager: &ErrorManager, level: LogLevel, text: &str) -> usize {
    let calls = AtomicUsize::new(0);
    let build = || {
        calls.fetch_add(1, Ordering::SeqCst);
        text.to_string()
    };
    match level {
        LogLevel::Debug => manager.log_debug_with(build),
        LogLevel::Info => manager.log_info_with(build),
        LogLevel::Warning => manager.log_warning_with(build),
        LogLevel::Error => manager.log_error_with(build),
        LogLevel::None => unreachable!("not a message level"),
    }
    calls.load(Ordering::SeqCst)
}

fn run_eager(manager: &ErrorManager, level: LogLevel, text: &str) {
    match level {
        LogLevel::Debug => manager.log_debug(text),
        LogLevel::Info => manager.log_info(text),
        LogLevel::Warning => manager.log_warning(text),
        LogLevel::Error => manager.log_error(text),
        LogLevel::None => unreachable!("not a message level"),
    }
}

/// Drops the `[HH:MM:SS.mmm]` stamp so two log buffers can be compared.
fn without_timestamps(log: &str) -> String {
    log.lines()
        .map(|line| match line.find("] ") {
            Some(end) if line.starts_with('[') => line[end + 2..].to_string(),
            _ => line.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn debug_on() -> OperationalSettings {
    OperationalSettings { debug_mode: DebugMode::Regular, ..OperationalSettings::default() }
}

#[test]
fn a_silent_manager_never_builds_a_message() {
    let manager = ErrorManager::new_isolated_silent();
    for level in LEVELS {
        assert!(!manager.would_log(level), "{:?} must not be written when output is off", level);
        assert_eq!(run_lazy(&manager, level, "never built"), 0, "{:?}", level);
    }
    assert_eq!(manager.get_log_contents(), "");
}

#[test]
fn a_level_below_the_filter_never_builds_a_message() {
    // A fresh manager filters at Info, so Debug is dropped.
    let manager = ErrorManager::new_isolated();
    assert!(!manager.would_log(LogLevel::Debug));
    assert_eq!(run_lazy(&manager, LogLevel::Debug, "dropped"), 0);
    assert_eq!(manager.get_log_contents(), "");

    // A debug mode lowers the filter, and the same call now builds and writes.
    manager.update_settings(debug_on());
    assert!(manager.would_log(LogLevel::Debug));
    assert_eq!(run_lazy(&manager, LogLevel::Debug, "kept"), 1);
    assert!(manager.get_log_contents().contains("kept"));
}

#[test]
fn each_level_builds_its_message_once_when_it_is_written() {
    let manager = ErrorManager::new_isolated();
    manager.update_settings(debug_on());
    for level in LEVELS {
        assert!(manager.would_log(level), "{:?}", level);
        assert_eq!(run_lazy(&manager, level, "once"), 1, "{:?}", level);
    }
    assert_eq!(manager.get_log_contents().lines().count(), 4);
}

#[test]
fn the_lazy_form_writes_the_line_the_eager_form_writes() {
    for level in LEVELS {
        let eager = ErrorManager::new_isolated();
        let lazy = ErrorManager::new_isolated();
        eager.update_settings(debug_on());
        lazy.update_settings(debug_on());

        let text = format!("module {} saw {} items", "binder", 42);
        run_eager(&eager, level, &text);
        assert_eq!(run_lazy(&lazy, level, &text), 1);

        let eager_log = without_timestamps(&eager.get_log_contents());
        assert!(!eager_log.is_empty(), "{:?} wrote nothing", level);
        assert_eq!(eager_log, without_timestamps(&lazy.get_log_contents()), "{:?}", level);
    }
}

#[test]
fn would_log_follows_the_enabled_flag() {
    let manager = ErrorManager::new_isolated();
    assert!(manager.would_log(LogLevel::Info));
    manager.set_log_enabled(false);
    for level in LEVELS {
        assert!(!manager.would_log(level));
    }
    manager.set_log_enabled(true);
    assert!(manager.would_log(LogLevel::Error));
    // Info and above pass the default filter, Debug does not.
    assert!(manager.would_log(LogLevel::Warning));
    assert!(!manager.would_log(LogLevel::Debug));
}

#[test]
fn the_closure_runs_without_the_lock_so_it_can_use_the_manager() {
    // A closure that reads the manager while building its message deadlocks if the lock is held.
    let (done, wait) = mpsc::channel();
    std::thread::spawn(move || {
        let manager = ErrorManager::new_isolated();
        manager.log_info_with(|| {
            format!(
                "seen from inside: {} / {}",
                manager.would_log(LogLevel::Info),
                manager.get_log_contents().len()
            )
        });
        let _ = done.send(manager.get_log_contents());
    });
    let log = wait
        .recv_timeout(Duration::from_secs(20))
        .expect("log_info_with deadlocked when the closure used the manager");
    assert!(log.contains("seen from inside: true / 0"), "{}", log);
}

#[test]
fn a_silent_loader_compiles_like_a_logging_one() {
    // The loaders are the callers that gave the lazy forms their reason to exist: every log
    // site in the compiler now builds its message only when it will be written. The result of a
    // compile must not depend on that.
    use dixscript::Runtime::DixLoader;
    let source = "@CONFIG(\n    version -> \"1.0.0\",\n    debug_mode -> \"verbose\"\n)\n\n\
                  @DATA(\n    app:\n        name = \"lazy\",\n        count = 3\n)\n";
    let quiet = DixLoader::new_silent().compile_to_document_from_str(source, "lazy.mdix");
    let loud = DixLoader::new().compile_to_document_from_str(source, "lazy.mdix");
    let quiet = quiet.expect("silent compile");
    let loud = loud.expect("logging compile");
    let converter = dixscript::Runtime::DixConverter::new();
    let quiet_json = converter.to_json_document(&quiet, false).expect("silent json");
    let loud_json = converter.to_json_document(&loud, false).expect("logging json");
    assert!(quiet_json.contains("lazy"), "{}", quiet_json);
    assert_eq!(quiet_json, loud_json);
}
