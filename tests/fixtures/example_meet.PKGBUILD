# Maintainer: Example <linux-packages at example dot org>

pkgname=example-meet
pkgver=245.0.0.beta001
pkgrel=1
pkgdesc="Example Meet: your cloud office"
arch=('x86_64' 'aarch64')
url="https://example.org"
license=('custom')
depends=('gtk3' 'libsecret' 'libxss' 'nss' 'xdg-utils' 'libappindicator-gtk3' 'org.freedesktop.secrets' 'libpulse')
options=(!debug)
source_x86_64=("https://download.example.org/Meet/0123456789abcdef0123456789abcdef/linux/debian/binary/245.0.0-beta001-meet_245.0.0-beta001_amd64.deb")
source_aarch64=("https://download.example.org/Meet/0123456789abcdef0123456789abcdef/linux/debian/binary/245.0.0-beta001-meet_245.0.0-beta001_arm64.deb")
sha256sums_x86_64=("aaaa0000bbbb1111cccc2222dddd3333eeee4444ffff5555aaaa6666bbbb7777")
sha256sums_aarch64=("1111aaaa2222bbbb3333cccc4444dddd5555eeee6666ffff7777aaaa8888bbbb")

prepare() {
    tar -xJf data.tar.xz
}
package() {
    cp --parents -a usr/{bin,lib/meet,share} "$pkgdir"
}
