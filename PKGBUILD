# Maintainer: klatooine
pkgname=th-linux-lcd
pkgver=0.1.0
pkgrel=1
pkgdesc="Thermaltake TH420V2 Ultra LCD controller for Linux"
arch=('x86_64' 'aarch64')
url="https://github.com/klatooine/th-linux-lcd"
license=('MIT')
depends=('libusb' 'python' 'python-pillow' 'gcc-libs' 'glibc' 'libglvnd' 'libxkbcommon' 'hicolor-icon-theme')
makedepends=('cargo' 'git')
optdepends=('git: notifications about new versions'
            'zenity: file picker for importing GIFs and images'
            'snixembed: tray icon on desktops without StatusNotifierItem support')
install=th-linux-lcd.install
# Builds the commit checked out next to this file, so `git pull && makepkg -si`
# always installs the current version. Uncommitted changes are not included.
source=("$pkgname::git+file://$startdir")
sha256sums=('SKIP')

pkgver() {
    cd "$pkgname"
    # 0.1.0.r12.g7e2f353: 12 commits after tag v0.1.0. Without tags: the Cargo.toml version.
    git describe --long --tags --match 'v[0-9]*' 2>/dev/null | sed 's/^v//; s/-/.r/; s/-/./' | grep . ||
        printf '%s.r%s.g%s\n' "$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)" \
            "$(git rev-list --count HEAD)" "$(git rev-parse --short HEAD)"
}

prepare() {
    cd "$pkgname"
    export RUSTUP_TOOLCHAIN=stable
    cargo fetch --locked --target "$(rustc -vV | sed -n 's/host: //p')"
}

build() {
    cd "$pkgname"
    export RUSTUP_TOOLCHAIN=stable
    export CARGO_TARGET_DIR=target
    cargo build --frozen --release --bin "$pkgname"
}

check() {
    cd "$pkgname"
    export RUSTUP_TOOLCHAIN=stable
    cargo test --frozen --lib
}

package() {
    cd "$pkgname"
    install -Dm755 "target/release/$pkgname" "$pkgdir/usr/bin/$pkgname"
    install -Dm644 pkg/70-thermaltake-lcd.rules "$pkgdir/usr/lib/udev/rules.d/70-thermaltake-lcd.rules"
    install -Dm644 th-linux-lcd.service "$pkgdir/usr/lib/systemd/user/th-linux-lcd.service"
    install -Dm644 pkg/th-linux-lcd.desktop "$pkgdir/usr/share/applications/th-linux-lcd.desktop"
    install -Dm644 pkg/th-linux-lcd-tray.desktop "$pkgdir/etc/xdg/autostart/th-linux-lcd-tray.desktop"
    install -Dm644 pkg/th-linux-lcd.svg "$pkgdir/usr/share/icons/hicolor/scalable/apps/th-linux-lcd.svg"
    install -Dm644 LICENSE "$pkgdir/usr/share/licenses/$pkgname/LICENSE"
}
