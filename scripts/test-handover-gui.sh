#!/bin/sh
set -eu

ROOT=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
TMP_DIR=$(mktemp -d)
trap 'rm -rf "$TMP_DIR"' EXIT HUP INT TERM

BIN_DIR="$TMP_DIR/prefix/bin"
mkdir -p "$BIN_DIR"
cp "$ROOT/scripts/handover-gui" "$BIN_DIR/handover-gui"
chmod +x "$BIN_DIR/handover-gui"

cat > "$BIN_DIR/handover-control" <<'EOF'
#!/bin/sh
if test "$#" -gt 0; then
	printf '%s\n' "$@" > "$HANDOVER_GUI_ARGS"
else
	: > "$HANDOVER_GUI_ARGS"
fi
printf '%s' "${HANDOVER_BIN_DIR-<unset>}" > "$HANDOVER_GUI_BINDIR"
EOF
chmod +x "$BIN_DIR/handover-control"

run_gui() {
	HANDOVER_GUI_ARGS="$TMP_DIR/args" \
	HANDOVER_GUI_BINDIR="$TMP_DIR/bindir" \
	"$BIN_DIR/handover-gui" "$@"
}

run_gui
if test "$(cat "$TMP_DIR/bindir")" != "$BIN_DIR"; then
	echo "handover-gui did not expose its installation bin directory" >&2
	exit 1
fi
if test -s "$TMP_DIR/args"; then
	echo "normal launch forwarded unexpected arguments" >&2
	exit 1
fi

expected="$TMP_DIR/expected"
run_gui --send
printf '%s\n' --send > "$expected"
if ! cmp -s "$expected" "$TMP_DIR/args"; then
	echo "--send without a payload did not forward --send" >&2
	exit 1
fi

hostile_path='weird $(touch SHOULD_NOT_EXIST); * file.txt'
run_gui --send "$hostile_path"
printf '%s\n' --send "$PWD/$hostile_path" > "$expected"
if ! cmp -s "$expected" "$TMP_DIR/args"; then
	echo "--send did not preserve and absolutize a relative resource" >&2
	diff -u "$expected" "$TMP_DIR/args" >&2 || true
	exit 1
fi
if test -e SHOULD_NOT_EXIST; then
	echo "--send evaluated shell syntax in a resource path" >&2
	exit 1
fi

for resource in 'https://example.test/a?b=c' 'HTTP://example.test/a' 'file:///tmp/a%20b.txt'; do
	run_gui --send "$resource"
	printf '%s\n' --send "$resource" > "$expected"
	if ! cmp -s "$expected" "$TMP_DIR/args"; then
		echo "--send changed a URL resource" >&2
		exit 1
	fi
done

if run_gui --send one two >"$TMP_DIR/stdout" 2>"$TMP_DIR/stderr"; then
	echo "--send accepted multiple resources" >&2
	exit 1
fi
if ! grep -Fq 'at most one file or URL' "$TMP_DIR/stderr"; then
	echo "--send did not explain its multiple-resource error" >&2
	exit 1
fi

echo "handover-gui launcher tests passed"
