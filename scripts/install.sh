#!/bin/sh
# Download, verify, and install the latest Handover Linux release.
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/mananlalwani/handover/main/scripts/install.sh | sh
#   HANDOVER_VERSION=v0.5.1 PREFIX="$HOME/.local" sh install.sh [--without-google-messages-setup]
set -eu

REPO="${HANDOVER_REPO:-mananlalwani/handover}"
PREFIX="${PREFIX:-$HOME/.local}"

need() {
	if ! command -v "$1" >/dev/null 2>&1; then
		echo "handover install: missing required command: $1" >&2
		exit 1
	fi
}

need curl
need gh
need tar
need sha256sum

os="$(uname -s)"
arch="$(uname -m)"
if [ "$os" != "Linux" ] || [ "$arch" != "x86_64" ]; then
	echo "handover install: prebuilt releases support x86_64 Linux (detected: $os $arch)." >&2
	echo "Build from source instead: https://github.com/$REPO#install" >&2
	exit 1
fi

tag="${HANDOVER_VERSION:-}"
if [ -z "$tag" ]; then
	effective="$(curl -fsSL -o /dev/null -w '%{url_effective}' "https://github.com/$REPO/releases/latest")"
	tag="${effective##*/}"
	case "$tag" in
		v[0-9]*.[0-9]*.[0-9]*) ;;
		*)
			echo "handover install: could not determine latest release tag from $effective" >&2
			exit 1
			;;
	esac
fi

version="${tag#v}"
archive="handover-${version}-x86_64-unknown-linux-gnu.tar.gz"
base_url="https://github.com/$REPO/releases/download/$tag"

tmp="$(mktemp -d "${TMPDIR:-/tmp}/handover-install.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT INT TERM

echo "Downloading Handover $tag..."
curl -fsSL --retry 2 "$base_url/$archive" -o "$tmp/$archive"
curl -fsSL --retry 2 "$base_url/SHA256SUMS" -o "$tmp/SHA256SUMS"

echo "Verifying SHA-256 checksum..."
(cd "$tmp" && sha256sum --check --ignore-missing SHA256SUMS)

echo "Verifying GitHub build provenance..."
gh attestation verify "$tmp/$archive" --repo "$REPO" \
	--signer-workflow "$REPO/.github/workflows/release.yml" \
	--source-ref "refs/tags/$tag"

mkdir -p "$tmp/unpack"
tar -xzf "$tmp/$archive" -C "$tmp/unpack" --strip-components=1

echo "Installing to $PREFIX..."
PREFIX="$PREFIX" sh "$tmp/unpack/install.sh" "$@"

echo "Handover $tag installed and handoverd is running."
case ":${PATH:-}:" in
	*":$PREFIX/bin:"*) ;;
	*)
		echo "Note: add $PREFIX/bin to your PATH to run handoverctl and handover-control from a terminal."
		;;
esac
