Name:       harbour-opencode-companion
Summary:    OpenCode companion for Sailfish OS
Version:    0.2.0
Release:    19
Group:      Applications
License:    MIT
URL:        https://github.com/i-love-coffee-i-love-tea/harbour-opencode-companion
Source0:    %{name}-%{version}.tar.bz2
Source1:    %{name}.profile
Source2:    %{name}.appdata.xml
Source3:    icons/86x86/%{name}.png
Source4:    icons/108x108/%{name}.png
Source5:    icons/128x128/%{name}.png
Source6:    icons/172x172/%{name}.png
Requires:   sailfishsilica-qt5
Requires:   libsailfishsecrets
# QR pairing page: import QtMultimedia 5.0 / Camera{} (PairingPage.qml)
Requires:   qt5-qtdeclarative-import-multimedia

# Renamed package: replacing the old harbour-opencode install removes it.
Obsoletes:  harbour-opencode <= 0.1.0-1
BuildRequires:  pkgconfig(sailfishapp) >= 1.0.2
BuildRequires:  pkgconfig(sailfishsecrets)
BuildRequires:  pkgconfig(Qt5Core)
BuildRequires:  pkgconfig(Qt5Qml)
BuildRequires:  pkgconfig(Qt5Quick)
# build.rs links -lQt5DBus (Secret Store calls)
BuildRequires:  pkgconfig(Qt5DBus)
BuildRequires:  cargo
BuildRequires:  rust
BuildRequires:  rust-std-static
BuildRequires:  gcc-c++
BuildRequires:  meego-rpm-config
BuildRequires:  patchelf

# Exclude Qt5Widgets — not actually used, but pulled in by cpp_build auto-linking
%define __requires_exclude ^libQt5Widgets.*$

%description
harbour-opencode-companion is a native Sailfish OS client for the opencode server
(`opencode serve`). It shows your sessions and lets you watch the agent
work live — text, reasoning and tool calls stream in over SSE — and send
prompts from the phone. The opencode engine always runs on your computer;
the phone is a thin monitor and chat client.

%prep
%setup -q -n %{name}-%{version}

# Don't scan the ELF binary for provides (see harbour-notesplus): the scan
# is pointless work and spurious Qt provides confuse the resolver.
# NOTE: deliberately NOT wrapped in sfdk's "# >> macros" markers.
# (rpm expands macros even inside comment lines, so no macro names with
# percent signs may appear in the prose of this spec.)
%define __provides_exclude_from ^%{_bindir}/.*$

# Rust target triple per build arch (whisperfish pattern); the install
# section uses it to find the binary deterministically instead of walking
# the whole target directory.
%ifarch %arm
%define rust_triple armv7-unknown-linux-gnueabihf
%endif
%ifarch aarch64
%define rust_triple aarch64-unknown-linux-gnu
%endif
%ifarch %ix86
%define rust_triple i686-unknown-linux-gnu
%endif

%build

# qmake setup (following Whisperfish's approach): qttypes tries qmake6 first,
# so point it straight to qmake.
export QMAKE=/usr/bin/qmake

# Cross-compilation setup (following Whisperfish's / rust-sailfish-example's
# approach): under SB2, rust is "accelerated" (x86 binary), so it needs
# SB2_RUST_TARGET_TRIPLE to know what arch to emit, plus explicit meego
# cross compilers and PKG_CONFIG_ALLOW_CROSS for the C side. Without it,
# cargo builds for its x86 host — on armv7hl ring's C build got x86 flags
# (-m32 -msse2) through the ARM compiler.
%ifarch %arm
export SB2_RUST_TARGET_TRIPLE=armv7-unknown-linux-gnueabihf
export CFLAGS_armv7_unknown_linux_gnueabihf=$CFLAGS
export CXXFLAGS_armv7_unknown_linux_gnueabihf=$CXXFLAGS
%endif
%ifarch aarch64
export SB2_RUST_TARGET_TRIPLE=aarch64-unknown-linux-gnu
export CFLAGS_aarch64_unknown_linux_gnu=$CFLAGS
export CXXFLAGS_aarch64_unknown_linux_gnu=$CXXFLAGS
%endif
%ifarch %ix86
export SB2_RUST_TARGET_TRIPLE=i686-unknown-linux-gnu
export CFLAGS_i686_unknown_linux_gnu=$CFLAGS
export CXXFLAGS_i686_unknown_linux_gnu=$CXXFLAGS
%endif

# Set meego cross compilers
export CARGO_TARGET_ARMV7_UNKNOWN_LINUX_GNUEABIHF_LINKER=armv7hl-meego-linux-gnueabi-gcc
export CC_armv7_unknown_linux_gnueabihf=armv7hl-meego-linux-gnueabi-gcc
export CXX_armv7_unknown_linux_gnueabihf=armv7hl-meego-linux-gnueabi-g++
export AR_armv7_unknown_linux_gnueabihf=armv7hl-meego-linux-gnueabi-ar
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-meego-linux-gnu-gcc
export CC_aarch64_unknown_linux_gnu=aarch64-meego-linux-gnu-gcc
export CXX_aarch64_unknown_linux_gnu=aarch64-meego-linux-gnu-g++
export AR_aarch64_unknown_linux_gnu=aarch64-meego-linux-gnu-ar

export PKG_CONFIG_ALLOW_CROSS_i686_unknown_linux_gnu=1
export PKG_CONFIG_ALLOW_CROSS_armv7_unknown_linux_gnueabihf=1
export PKG_CONFIG_ALLOW_CROSS_aarch64_unknown_linux_gnu=1

# Serial cargo jobs: every cargo file operation goes through sb2's pseudo
# server; -j4 traffic on 2-core CI runners is implicated in sb2 pseudo
# deadlocks that hang the FIRST filesystem walk after compilation (CI hung
# there repeatedly; harbour-notesplus builds stable with -j1).
# --as-needed drops the spurious Qt5Widgets NEEDED instead of patchelf
# rewriting the whole binary later (also the notesplus approach).
export CARGO_BUILD_JOBS=1
export RUSTFLAGS="-C link-arg=-Wl,--as-needed"
rustc --version
cargo --version

cargo build --release --locked -p harbour-opencode-companion -j 1
echo "=== cargo done: $(date -u +%%H:%%M:%%S) ==="

%install
echo "=== install starts: $(date -u +%%H:%%M:%%S) ==="
rm -rf %{buildroot}
mkdir -p %{buildroot}%{_bindir}

# The binary lives in target/<rust-triple>/release/ when cross-compiling;
# probe the two known paths. (A `find target` here used to hang for an hour
# under sb2 pseudo on CI runners — walking 100k+ files one intercepted
# syscall at a time.)
BINARY=""
for candidate in \
    "target/%{rust_triple}/release/%{name}" \
    "target/release/%{name}"; do
  if [ -x "$candidate" ]; then
    BINARY="$candidate"
    break
  fi
done
if [ -z "$BINARY" ]; then
  echo "ERROR: harbour-opencode-companion binary not found"
  find target -name harbour-opencode-companion -type f | head -20
  exit 1
fi
install -m 755 "$BINARY" %{buildroot}%{_bindir}/%{name}

# Remove spurious QtWidgets dependency (belt and braces: the as-needed
# link flags in the build section should already have dropped it).
patchelf --remove-needed libQt5Widgets.so.5 %{buildroot}%{_bindir}/%{name} 2>/dev/null || true
echo "=== binary installed: $(date -u +%%H:%%M:%%S) ==="

mkdir -p %{buildroot}%{_datadir}/%{name}/qml
cp -r qml/* %{buildroot}%{_datadir}/%{name}/qml/

# Compiled translation catalogues, committed to the repo (regenerate with
# lupdate + lrelease from the SDK — see DEVELOPMENT.md, section i18n). The
# binary loads them from this directory at startup.
mkdir -p %{buildroot}%{_datadir}/%{name}/translations
for qm in translations/*.qm; do
  [ -f "$qm" ] && install -m 644 "$qm" %{buildroot}%{_datadir}/%{name}/translations/
done
echo "=== translations installed: $(date -u +%%H:%%M:%%S) ==="

mkdir -p %{buildroot}%{_datadir}/applications
cat > %{buildroot}%{_datadir}/applications/%{name}.desktop << EOF
[Desktop Entry]
Type=Application
X-Nemo-Application-Type=silica-qt5
Icon=%{name}
Exec=%{name}
Name=OpenCode Companion

[X-Sailjail]
Permissions=Internet;Camera;Secrets
OrganizationName=org.gobuki
ApplicationName=harbour-opencode-companion
EOF

mkdir -p %{buildroot}%{_sysconfdir}/sailjail/permissions
install -m 644 %{_sourcedir}/%{name}.profile %{buildroot}%{_sysconfdir}/sailjail/permissions/

# AppStream metadata (OpenRepos/Harbour store metadata).
mkdir -p %{buildroot}%{_datadir}/metainfo
install -m 644 %{_sourcedir}/%{name}.appdata.xml %{buildroot}%{_datadir}/metainfo/%{name}.metainfo.xml

mkdir -p %{buildroot}%{_datadir}/icons/hicolor/86x86/apps
install -m 644 %{_sourcedir}/icons/86x86/%{name}.png %{buildroot}%{_datadir}/icons/hicolor/86x86/apps/%{name}.png
mkdir -p %{buildroot}%{_datadir}/icons/hicolor/108x108/apps
install -m 644 %{_sourcedir}/icons/108x108/%{name}.png %{buildroot}%{_datadir}/icons/hicolor/108x108/apps/%{name}.png
mkdir -p %{buildroot}%{_datadir}/icons/hicolor/128x128/apps
install -m 644 %{_sourcedir}/icons/128x128/%{name}.png %{buildroot}%{_datadir}/icons/hicolor/128x128/apps/%{name}.png
mkdir -p %{buildroot}%{_datadir}/icons/hicolor/172x172/apps
install -m 644 %{_sourcedir}/icons/172x172/%{name}.png %{buildroot}%{_datadir}/icons/hicolor/172x172/apps/%{name}.png

%files
%defattr(-,root,root,-)
%license LICENSE
%{_bindir}/%{name}
%{_datadir}/%{name}/qml
%{_datadir}/%{name}/translations
%{_datadir}/applications/%{name}.desktop
%config %{_sysconfdir}/sailjail/permissions/%{name}.profile
%{_datadir}/metainfo/%{name}.metainfo.xml
%{_datadir}/icons/hicolor/86x86/apps/%{name}.png
%{_datadir}/icons/hicolor/108x108/apps/%{name}.png
%{_datadir}/icons/hicolor/128x128/apps/%{name}.png
%{_datadir}/icons/hicolor/172x172/apps/%{name}.png
