#!/bin/sh
# Install Paradox for this user on macOS or Linux. No administrator rights needed.
#   PARADOX_INSTALL_DIR  where to put it (default: ~/.local/bin)
#   PARADOX_DOWNLOAD     where to get it (default: this exact version)
set -eu
from=${PARADOX_DOWNLOAD:-https://github.com/Yash-Maderna/paradox/releases/download/v0.1.0-test.1}
into=${PARADOX_INSTALL_DIR:-$HOME/.local/bin}
stop() { echo "paradox install: $1" >&2; exit 1; }

case "$(uname -s)" in
  Linux) system=linux ;;
  Darwin) system=macos ;;
  *) stop "this script is for macOS and Linux; on Windows use install.ps1" ;;
esac
case "$(uname -m)" in
  x86_64 | amd64) chip=x64 ;;
  arm64 | aarch64) chip=arm64 ;;
  *) stop "there is no download for $(uname -m)" ;;
esac
command -v git >/dev/null || stop "Git is needed first: https://git-scm.com/downloads"
command -v curl >/dev/null || stop "curl is needed to download Paradox"

file=paradox-$system-$chip.tar.gz
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
curl -fsSL "$from/$file" -o "$work/$file" || stop "could not download $from/$file"
curl -fsSL "$from/SHA256SUMS" -o "$work/SHA256SUMS" || stop "could not download the checksums"
wanted=$(awk -v file="$file" '$2 == file { print $1 }' "$work/SHA256SUMS")
if command -v sha256sum >/dev/null; then
  got=$(sha256sum "$work/$file" | cut -d' ' -f1)
else
  got=$(shasum -a 256 "$work/$file" | cut -d' ' -f1)
fi
[ -n "$wanted" ] && [ "$wanted" = "$got" ] || stop "the download is damaged or was changed; nothing was installed"

tar -xzf "$work/$file" -C "$work"
mkdir -p "$into" && cp "$work/paradox/paradox" "$into/.paradox-new" ||
  stop "cannot write to $into; nothing was installed"
chmod 755 "$into/.paradox-new"
mv -f "$into/.paradox-new" "$into/paradox"
mkdir -p "${XDG_DATA_HOME:-$HOME/.local/share}/paradox"
cp "$work/paradox/LICENSE" "$work/paradox/THIRD_PARTY.txt" "${XDG_DATA_HOME:-$HOME/.local/share}/paradox/"
"$into/paradox" --help >/dev/null || stop "installed, but the program does not start on this computer"
echo "Paradox is installed: $into/paradox"
case ":$PATH:" in
  *":$into:"*)
    first=$(command -v paradox || :)
    [ "$first" = "$into/paradox" ] || echo "Another paradox comes first and would be used instead: $first"
    echo "Next, in your project: paradox init" ;;
  *)
    line="echo 'export PATH=\"$into:\$PATH\"' >>"
    case "${SHELL:-}" in
      */fish) line="fish_add_path \"$into\"" profile= ;;
      */zsh) profile='~/.zshrc' ;;
      */bash) if [ $system = macos ]; then profile='~/.bash_profile'; else profile='~/.bashrc'; fi ;;
      *) profile='~/.profile' ;;
    esac
    echo "Your terminal cannot find it yet. Run this line once, then open a new terminal:"
    echo "  $line $profile"
    echo "Then, in your project: paradox init" ;;
esac
