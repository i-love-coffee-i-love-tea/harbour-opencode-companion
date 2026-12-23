// Compiles the `cpp!` block in src/main.rs (the Qt message-handler
// diagnostic). Mirrors the vendored sailors' build.rs: query qmake for the
// Qt headers, let cpp_build extract + compile the inline C++.
use std::process::Command;

fn qmake_query(var: &str) -> Result<String, std::io::Error> {
    let qmake = std::env::var("QMAKE").unwrap_or_else(|_| "qmake".to_string());
    let output = Command::new(qmake).args(&["-query", var]).output()?;
    if !output.status.success() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Other,
            format!(
                "qmake returned with error:\n{}\n{}",
                std::str::from_utf8(&output.stderr).unwrap_or_default(),
                std::str::from_utf8(&output.stdout).unwrap_or_default()
            ),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn main() {
    println!("cargo:rerun-if-changed=src/main.rs");

    let mut cfg = cpp_build::Config::new();

    match qmake_query("QT_INSTALL_HEADERS") {
        Ok(qt_include_path) => {
            cfg.include(&qt_include_path);
        }
        Err(e) => {
            // Host-side `cargo check` without qmake: include paths can be
            // supplied via CXXFLAGS instead (the stub-header trick).
            println!("cargo:warning=qmake query failed ({e}); relying on CXXFLAGS for includes");
        }
    }

    cfg.flag("-Wno-deprecated-copy");
    // Sailfish Secrets headers and libraries are provided by the Sailfish SDK.
    cfg.include("/usr/include/Sailfish");
    // rust-cpp's static library is linked after these libraries. Keep the
    // Secrets library even when --as-needed would otherwise discard it.
    println!("cargo:rustc-link-arg=-Wl,--no-as-needed");
    println!("cargo:rustc-link-arg=-lsailfishsecrets");
    println!("cargo:rustc-link-arg=-lQt5DBus");
    cfg.build("src/main.rs");
}