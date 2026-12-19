# Maintainer: Justcakenl
#
# Builds and installs this checkout (no download). In the project folder:
#     makepkg -si
pkgname=cakefs
pkgver=0.1.0
pkgrel=1
pkgdesc="Fast terminal file manager and disk usage viewer for Arch Linux"
arch=('x86_64' 'aarch64')
url="https://github.com/Justcakenl/CakeFS"
license=('AGPL-3.0-only')
depends=('gcc-libs' 'glibc')
makedepends=('cargo')
optdepends=('wl-clipboard: copy a path or command (y)'
            'xdg-utils: open in the file manager (o)'
            'pacman-contrib: paccache for the clean-up suggestion')
# Cargo.toml already does LTO; no separate debug package.
options=('!lto' '!debug')

# makepkg's default work folder is ./src, which is the Rust source folder
# here. Keep makepkg's files in ./.makepkg, so `makepkg -c` or `-C` can never
# remove source code.
BUILDDIR="$startdir/.makepkg"

prepare() {
  cd "$startdir"
  cargo fetch --locked
}

build() {
  cd "$startdir"
  CARGO_TARGET_DIR="$srcdir/target" cargo build --release --frozen
}

check() {
  cd "$startdir"
  CARGO_TARGET_DIR="$srcdir/target" cargo test --frozen
}

package() {
  install -Dm755 "$srcdir/target/release/$pkgname" "$pkgdir/usr/bin/$pkgname"
  ln -s "$pkgname" "$pkgdir/usr/bin/CakeFS"
  install -Dm644 "$startdir/README.md" "$pkgdir/usr/share/doc/$pkgname/README.md"
  install -Dm644 "$startdir/LICENSE" "$pkgdir/usr/share/licenses/$pkgname/LICENSE"
  install -Dm644 "$startdir/packaging/$pkgname.desktop" "$pkgdir/usr/share/applications/$pkgname.desktop"
  for n in 16 32 48 64 128 256 512; do
    install -Dm644 "$startdir/packaging/icons/$pkgname-$n.png" \
      "$pkgdir/usr/share/icons/hicolor/${n}x$n/apps/$pkgname.png"
  done
}
