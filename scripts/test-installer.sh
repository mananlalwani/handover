#!/bin/sh
# Exercise the release installer with local command stubs; no network is used.
set -eu

repo_root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
tmp=$(mktemp -d "${TMPDIR:-/tmp}/handover-installer-test.XXXXXX")
trap 'rm -rf "$tmp"' EXIT INT TERM

mkdir -p "$tmp/bin"
cat >"$tmp/bin/curl" <<'EOF'
#!/bin/sh
set -eu
url=
output=
while [ "$#" -gt 0 ]; do
	case "$1" in
		-o) output=$2; shift 2 ;;
		*) url=$1; shift ;;
	esac
done
case "$url" in
	*/SHA256SUMS)
		case "${CHECKSUM_MODE:-valid}" in
			omitted) printf '%s  some-other-archive.tar.gz\n' "$ARCHIVE_SHA256" >"$output" ;;
			wrong) printf '%064d  handover-1.2.3-x86_64-unknown-linux-gnu.tar.gz\n' 0 >"$output" ;;
			duplicate)
				printf '%s  handover-1.2.3-x86_64-unknown-linux-gnu.tar.gz\n' "$ARCHIVE_SHA256" >"$output"
				printf '%s  handover-1.2.3-x86_64-unknown-linux-gnu.tar.gz\n' "$ARCHIVE_SHA256" >>"$output"
				;;
			*) printf '%s  handover-1.2.3-x86_64-unknown-linux-gnu.tar.gz\n' "$ARCHIVE_SHA256" >"$output" ;;
		esac
		;;
	*) printf 'fixture archive\n' >"$output" ;;
esac
EOF
cat >"$tmp/bin/gh" <<'EOF'
#!/bin/sh
set -eu
[ "$1" = attestation ]
[ "$2" = verify ]
shift 2
[ -f "$1" ]
shift
[ "$1" = --repo ]
[ "$2" = test-owner/test-repo ]
shift 2
[ "$1" = --signer-workflow ]
[ "$2" = test-owner/test-repo/.github/workflows/release.yml ]
shift 2
[ "$1" = --source-ref ]
[ "$2" = refs/tags/v1.2.3 ]
[ "${GH_VERIFY_FAIL:-0}" = 0 ]
EOF
cat >"$tmp/bin/tar" <<'EOF'
#!/bin/sh
set -eu
destination=
while [ "$#" -gt 0 ]; do
	if [ "$1" = -C ]; then destination=$2; shift 2; else shift; fi
done
mkdir -p "$destination"
cat >"$destination/install.sh" <<'INSTALLER'
#!/bin/sh
printf installed >"$INSTALL_MARKER"
INSTALLER
chmod +x "$destination/install.sh"
EOF
chmod +x "$tmp/bin/curl" "$tmp/bin/gh" "$tmp/bin/tar"

archive="$tmp/archive.fixture"
printf 'fixture archive\n' >"$archive"
ARCHIVE_SHA256=$(sha256sum "$archive" | awk '{print $1}')
export ARCHIVE_SHA256
export PATH="$tmp/bin:$PATH"
export INSTALL_MARKER="$tmp/installed"
export HANDOVER_REPO=test-owner/test-repo
export HANDOVER_VERSION=v1.2.3
export PREFIX="$tmp/prefix"

if ! sh "$repo_root/scripts/install.sh" >"$tmp/success.log" 2>&1; then
	cat "$tmp/success.log" >&2
	echo 'installer unexpectedly failed when attestation verification succeeded' >&2
	exit 1
fi
[ -f "$INSTALL_MARKER" ]

rm -f "$INSTALL_MARKER"
for mode in omitted wrong duplicate; do
	if CHECKSUM_MODE="$mode" sh "$repo_root/scripts/install.sh" >"$tmp/$mode.log" 2>&1; then
		echo "installer succeeded with $mode checksum entry" >&2
		exit 1
	fi
	[ ! -e "$INSTALL_MARKER" ]
done

if HANDOVER_VERSION=v1.2.3-extra sh "$repo_root/scripts/install.sh" >"$tmp/malformed-tag.log" 2>&1; then
	echo 'installer accepted a malformed explicit release tag' >&2
	exit 1
fi
[ ! -e "$INSTALL_MARKER" ]

if GH_VERIFY_FAIL=1 sh "$repo_root/scripts/install.sh" >"$tmp/failure.log" 2>&1; then
	echo 'installer succeeded despite failed attestation verification' >&2
	exit 1
fi
[ ! -e "$INSTALL_MARKER" ]
echo 'installer checksum, tag, success, and attestation-failure cases passed'
