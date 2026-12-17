#!/bin/sh
# Installs tsugi, or updates it: the build for this computer, into ~/.local/bin.
set -eu

install() {
    case "$(uname -s) $(uname -m)" in
        "Darwin arm64") target=aarch64-apple-darwin ;;
        "Darwin x86_64") target=x86_64-apple-darwin ;;
        "Linux x86_64") target=x86_64-unknown-linux-musl ;;
        "Linux aarch64" | "Linux arm64") target=aarch64-unknown-linux-musl ;;
        *)
            echo "tsugi has no build for $(uname -s) $(uname -m)." >&2
            exit 1
            ;;
    esac
    from=${TSUGI_FROM:-https://github.com/larstalian/tsugi/releases/latest/download}
    bin=$HOME/.local/bin

    mkdir -p "$bin"
    tmp=$(mktemp -d "$bin/.tsugi.XXXXXX")
    trap 'rm -rf "$tmp"' EXIT
    curl -fsSL -o "$tmp/tsugi.tar.gz" "$from/tsugi-$target.tar.gz"
    tar -xzf "$tmp/tsugi.tar.gz" -C "$tmp"
    # Moved into place, so a tsugi that's running keeps the file it started from.
    mv "$tmp/tsugi" "$bin/tsugi"

    echo "tsugi is in $bin."
    case ":$PATH:" in
        *":$bin:"*) ;;
        *) echo "That folder isn't on your PATH. Add this line to your shell's profile, then open a new terminal:"
           echo "  export PATH=\"\$HOME/.local/bin:\$PATH\"" ;;
    esac
    echo "\`tsugi add\` signs in to another account. \`tsugi on\` starts the background service, or starts it again after an update."
}

# Called on the last line, so half a download does nothing.
install
