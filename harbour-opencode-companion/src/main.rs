// The cpp! macro expands deeply; same limit the vendored sailors uses.
#![recursion_limit = "512"]
//! harbour-opencode-companion — native Sailfish OS client for a remote opencode server.
//!
//! Bootstrap order (deliberate): register the QML type, create the bridge and
//! hand its queues to the worker thread, THEN create the Qt application. The
//! bridge lives in a `RefCell` pinned for the whole process; QML reaches it as
//! the `bridge` context property.

use std::cell::RefCell;
use std::ffi::{CStr, CString};
use std::os::unix::fs::PermissionsExt;

use cpp::cpp;
use qmetaobject::{qml_register_type, QObjectPinned};
use sailors::sailfishapp::QmlApp;

mod bridge;
mod worker;

use bridge::AppBridge;

const APP_NAME: &str = "harbour-opencode-companion";
/// Relative to the app's install root (`SailfishApp::pathTo`), which the RPM
/// spec puts QML under.
const MAIN_QML: &str = "qml/harbour-opencode-companion.qml";

fn init_logging() {
    // stderr; the launcher/sfdk environment captures it (journalctl / syslog).
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("info,oc_client=debug"),
    )
    .format_target(false)
    .format_timestamp_millis()
    .init();
}

/// Diagnostic (white-screen saga): Sailfish's Qt routes qWarning/QML errors
/// to the journal, which `defaultuser` cannot read. This installs a Qt
/// message handler that appends every message to `qtlog.txt` next to
/// `settings.json` — reachable over SSH in both launch modes (a direct SSH
/// launch writes under `~/.config/harbour-opencode-companion/`; a sailjail launch under
/// the app's private home, `~/.local/share/harbour-opencode-companion/...`).
///
/// cpp_build emits brace-only `cpp!` blocks at file scope (the pattern the
/// vendored sailors uses for its Qt includes) and captured blocks as function
/// bodies — preprocessor directives are illegal inside a function body, so
/// the includes live in their own block. Remove the whole logger once the
/// app renders reliably.
fn install_qt_file_logger() {
    let path = oc_client::Settings::path().with_file_name("qtlog.txt");
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // Pre-create the file owner-only (mirrors settings.json handling); the
    // C++ side then only ever appends.
    if std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(&path)
        .is_ok()
    {
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    let Ok(c_path) = CString::new(path.to_string_lossy().as_bytes()) else {
        return;
    };
    let path_ptr = c_path.as_ptr();

    cpp! {{
        #include <cstdio>
        #include <QtCore/qlogging.h>
        #include <QtCore/QString>
    }}

    // cpp! bodies expand to raw FFI calls — hence the unsafe wrapper
    // (same pattern as the vendored sailors).
    unsafe {
        cpp!([path_ptr as "const char*"] {
        static char oc_log_path[512];
        snprintf(oc_log_path, sizeof(oc_log_path), "%s", path_ptr);
        qInstallMessageHandler([](QtMsgType type, const QMessageLogContext& ctx,
                                 const QString& msg) {
            static FILE* f = nullptr;
            if (!f) {
                f = fopen(oc_log_path, "a");
                if (!f) {
                    return;
                }
            }
            const char* kind;
            switch (type) {
                case QtDebugMsg:    kind = "D"; break;
                case QtWarningMsg:  kind = "W"; break;
                case QtCriticalMsg: kind = "C"; break;
                case QtFatalMsg:    kind = "F"; break;
                default:            kind = "I"; break;
            }
            fprintf(f, "%s %s:%d %s\n",
                    kind,
                    ctx.file ? ctx.file : "?",
                    ctx.line,
                    msg.toUtf8().constData());
            fflush(f);
        });
        });
    }
}

fn main() {
    init_logging();
    log::info!("harbour-opencode-companion starting");

    // Capture Qt/QML messages from the very start; installed again after the
    // QApplication is built, in case Sailfish's Qt swaps in its own (journal)
    // handler during startup.
    install_qt_file_logger();

    qml_register_type::<AppBridge>(
        CStr::from_bytes_with_nul(b"HarbourOpencode\0").expect("valid CStr"),
        1,
        0,
        CStr::from_bytes_with_nul(b"AppBridge\0").expect("valid CStr"),
    );

    let bridge = RefCell::new(AppBridge::default());
    let bridge_pinned = unsafe { QObjectPinned::new(&bridge) };
    let (cmds, shared) = bridge_pinned.borrow().queues();

    // Auto-connect to the last successful server, if any. The connect command
    // is processed by the worker as soon as its loop starts.
    let settings = oc_client::Settings::load();
    if settings.is_configured() {
        log::info!("auto-connecting to {}", settings.server_url);
        bridge_pinned.borrow().connect(
            &settings.server_url,
            &settings.username,
            &settings.password,
        );
    }

    // All IO lives off the Qt main thread; the bridge queues are the only
    // coupling.
    let worker = worker::spawn(cmds, shared);

    // NOTE: deliberately NOT calling `QmlApp::install_default_translator()`:
    // the vendored implementation installs a *stack-local* QTranslator into
    // QCoreApplication and lets it dangle the moment the call returns — every
    // later translation lookup (which QML loading does constantly) is then a
    // use-after-free. harbour-retrofit does not call it either; translations
    // are not needed for v1.
    let mut app = QmlApp::application(APP_NAME.to_string());
    install_qt_file_logger();
    app.set_object_property("bridge".into(), bridge_pinned);
    // Diagnostic bisection: OPENCODE_TRIVIAL_QML=1 loads a trivial page
    // instead of the real UI. If the trivial page renders, the Rust
    // bootstrap (bridge, worker, type registration) is fine and the white
    // page lives in the QML content; if it is white too, the bootstrap is
    // the suspect.
    let qml = if std::env::var_os("OPENCODE_TRIVIAL_QML").is_some() {
        QmlApp::path_to("qml/trivial.qml".into())
    } else {
        QmlApp::path_to(MAIN_QML.into())
    };
    app.set_source(qml);
    app.show_full_screen();
    app.exec();

    log::info!("QML closed, exiting");
    // The worker loop exits only on Cmd::Shutdown; without this the join
    // hangs forever (observed on device: the process lingered after the
    // window was closed).
    bridge_pinned.borrow().shutdown();
    let _ = worker.join();
}