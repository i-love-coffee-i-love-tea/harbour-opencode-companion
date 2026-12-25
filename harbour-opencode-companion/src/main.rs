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
use qmetaobject::{qml_register_type, QObjectPinned, QByteArray, QString};
use sailors::sailfishapp::QmlApp;

mod bridge;
mod qr;
mod worker;

use bridge::AppBridge;

const APP_NAME: &str = "harbour-opencode-companion";
/// Relative to the app's install root (`SailfishApp::pathTo`), which the RPM
/// spec puts QML under.
const MAIN_QML: &str = "qml/harbour-opencode-companion.qml";

fn init_logging() {
    // stderr; the launcher/sfdk environment captures it (journalctl / syslog).
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("info,opencode_client=debug"),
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
    let path = opencode_client::Settings::path().with_file_name("qtlog.txt");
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

cpp! {{
    #include <QtCore/QCoreApplication>
    #include <QtCore/QLocale>
    #include <QtCore/QTranslator>

    /// Load the catalogue the RPM ships for the current locale and install
    /// it, parented to the application object so its lifetime exactly matches
    /// what QCoreApplication requires. The catalogues are installed under
    /// their full lrelease names (`harbour-opencode-companion_<locale>.qm`),
    /// so the loader uses that prefix and tries the full locale first, then
    /// the bare language. Missing catalogues are fine: qsTr() then just
    /// returns the English source strings.
    static void installTranslations(const QString &dir)
    {
        QCoreApplication *app = QCoreApplication::instance();
        if (!app)
            return;
        const QString locale = QLocale::system().name();      // e.g. "de_DE"
        const QString language = locale.section('_', 0, 0);   // e.g. "de"
        const QString prefix = QStringLiteral("harbour-opencode-companion_");
        QTranslator *translator = new QTranslator(app);
        if (translator->load(dir + QLatin1Char('/') + prefix + locale + QStringLiteral(".qm"))
            || translator->load(dir + QLatin1Char('/') + prefix + language + QStringLiteral(".qm"))) {
            app->installTranslator(translator);
        } else {
            delete translator;
        }
    }
}}

/// Install the compiled translation catalogues shipped by the RPM
/// (`/usr/share/<app>/translations`). Must run after the QApplication exists
/// and before any QML is loaded.
fn install_translations() {
    let dir = format!("/usr/share/{APP_NAME}/translations");
    let dir = QString::from(dir.as_str());
    unsafe {
        cpp!([dir as "QString"] { installTranslations(dir); });
    }
}

cpp! {{
    #include <Secrets/secretmanager.h>
    #include <Secrets/secret.h>
    #include <Secrets/storesecretrequest.h>
    #include <Secrets/storedsecretrequest.h>
    #include <Secrets/deletesecretrequest.h>
    #include <Secrets/result.h>
    #include <QtCore/QByteArray>
    #include <QtCore/QString>

    static Sailfish::Secrets::Secret::Identifier opencodeSecretIdentifier()
    {
        return Sailfish::Secrets::Secret::Identifier(
            QStringLiteral("opencode-password"),
            QString(),
            Sailfish::Secrets::SecretManager::DefaultStoragePluginName);
    }
}}

/// Store the OpenCode password as a standalone secret protected by the device
/// lock. An empty error string means success.
pub fn store_secret(password: &str) -> Result<(), String> {
    let password = QByteArray::from(password);
    let error: QString = unsafe {
        cpp!([password as "QByteArray"] -> QString as "QString" {
            Sailfish::Secrets::SecretManager manager;
            Sailfish::Secrets::Secret secret(opencodeSecretIdentifier());
            secret.setData(password);
            secret.setType(Sailfish::Secrets::Secret::TypeBlob);

            Sailfish::Secrets::StoreSecretRequest request;
            request.setManager(&manager);
            request.setSecretStorageType(
                Sailfish::Secrets::StoreSecretRequest::StandaloneDeviceLockSecret);
            request.setDeviceLockUnlockSemantic(
                Sailfish::Secrets::SecretManager::DeviceLockKeepUnlocked);
            request.setAccessControlMode(
                Sailfish::Secrets::SecretManager::OwnerOnlyMode);
            request.setEncryptionPluginName(
                Sailfish::Secrets::SecretManager::DefaultEncryptionPluginName);
            request.setUserInteractionMode(
                Sailfish::Secrets::SecretManager::SystemInteraction);
            request.setSecret(secret);
            request.startRequest();
            request.waitForFinished();

            if (request.result().code() == Sailfish::Secrets::Result::Succeeded)
                return QString();
            if (!request.result().errorMessage().isEmpty())
                return request.result().errorMessage();
            return QStringLiteral("Secret Store request failed");
        })
    };
    let message: String = error.into();
    if message.is_empty() { Ok(()) } else { Err(message) }
}

/// Remove the previous standalone password before storing its replacement.
/// Standalone secrets cannot be overwritten directly by StoreSecretRequest.
pub fn delete_secret() -> Result<(), String> {
    let error: QString = unsafe {
        cpp!([] -> QString as "QString" {
            Sailfish::Secrets::SecretManager manager;
            Sailfish::Secrets::DeleteSecretRequest request;
            request.setManager(&manager);
            request.setIdentifier(opencodeSecretIdentifier());
            request.setUserInteractionMode(
                Sailfish::Secrets::SecretManager::SystemInteraction);
            request.startRequest();
            request.waitForFinished();
            if (request.result().code() == Sailfish::Secrets::Result::Succeeded)
                return QString();
            if (!request.result().errorMessage().isEmpty())
                return request.result().errorMessage();
            return QStringLiteral("Could not delete existing Secret Store password");
        })
    };
    let message: String = error.into();
    if message.is_empty() { Ok(()) } else { Err(message) }
}

/// Load the OpenCode password from Sailfish Secret Store. The worker calls this
/// after QApplication exists, so device-lock interaction can be serviced.
pub fn load_secret() -> Result<String, String> {
    let data: QByteArray = unsafe {
        cpp!([] -> QByteArray as "QByteArray" {
            Sailfish::Secrets::SecretManager manager;
            Sailfish::Secrets::StoredSecretRequest request;
            request.setManager(&manager);
            request.setIdentifier(opencodeSecretIdentifier());
            request.setUserInteractionMode(
                Sailfish::Secrets::SecretManager::SystemInteraction);
            request.startRequest();
            request.waitForFinished();
            if (request.result().code() != Sailfish::Secrets::Result::Succeeded)
                return QByteArray();
            return request.secret().data();
        })
    };
    let password = data
        .to_str()
        .map_err(|e| format!("Secret Store password is not UTF-8: {e}"))?
        .to_string();
    if password.is_empty() {
        Err("No saved OpenCode password in Sailfish Secret Store".to_string())
    } else {
        Ok(password)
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

    // All IO lives off the Qt main thread; the bridge queues are the only
    // coupling.
    let worker = worker::spawn(cmds, shared);

    // NOTE: deliberately NOT calling `QmlApp::install_default_translator()`:
    // the vendored implementation installs a *stack-local* QTranslator into
    // QCoreApplication and lets it dangle the moment the call returns — every
    // later translation lookup (which QML loading does constantly) is then a
    // use-after-free. Our own install_translations() below leaks nothing:
    // the translator is heap-allocated and parented to the application.
    let mut app = QmlApp::application(APP_NAME.to_string());
    install_qt_file_logger();
    install_translations();

    // Auto-connect only after QApplication exists. There is no password in
    // the settings file: the worker always resolves it from Sailfish Secret
    // Store before connecting (an empty password means "load from the store").
    let settings = opencode_client::Settings::load();
    if settings.is_configured() {
        log::info!("auto-connecting to {}", settings.server_url);
        bridge_pinned.borrow().connect(
            &settings.server_url,
            &settings.username,
            "",
        );
    }

    app.set_object_property("bridge".into(), bridge_pinned);
    app.set_source(QmlApp::path_to(MAIN_QML.into()));
    app.show_full_screen();
    app.exec();

    log::info!("QML closed, exiting");
    // The worker loop exits only on Cmd::Shutdown; without this the join
    // hangs forever (observed on device: the process lingered after the
    // window was closed).
    bridge_pinned.borrow().shutdown();
    let _ = worker.join();
}