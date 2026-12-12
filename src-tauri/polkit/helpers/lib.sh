# Shared by the tuxhub admin helpers. pkexec runs a helper as root with a
# clean environment. A helper accepts only fixed words and package names,
# runs programs by their full path and never hands an argument to a shell.

PATH=/usr/sbin:/usr/bin:/sbin:/bin
export PATH
umask 077

# Folder of the package managers.
BIN=/usr/bin
# Largest package accepted on standard input (1 GiB).
MAX_PACKAGE_BYTES=1073741824

fail() {
    printf 'tuxhub: %s\n' "$*" >&2
    exit 2
}

# A package name: letters, digits and . _ + -, not starting with -, no "..".
check_name() {
    case $1 in
    '' | -* | . | *..* | *[!A-Za-z0-9._+-]*) fail "invalid package name: $1" ;;
    esac
    [ "${#1}" -le 255 ] || fail "package name is too long"
}

# Checks every argument from the first on as a package name.
check_names() {
    [ $# -ge 1 ] || fail "no package given"
    for name in "$@"; do
        check_name "$name"
    done
}

# Fails unless the package manager $1 is one of the words after it.
check_manager() {
    manager=$1
    shift
    for allowed in "$@"; do
        [ "$manager" = "$allowed" ] && return 0
    done
    fail "unsupported package manager: $manager"
}

# Runs a program and exits with its status. 126 and 127 mean "prompt
# closed" to tuxhub (pkexec's codes), so a failing program reports 1 instead.
run() {
    "$@"
    status=$?
    case $status in
    126 | 127) status=1 ;;
    esac
    exit "$status"
}

# Reads a package of type $1 (rpm or deb) from standard input into a new
# folder only root can read, so it cannot change after the checks. Sets
# PACKAGE; the folder is removed on exit.
read_package() {
    case $1 in
    rpm | deb) ;;
    *) fail "unsupported package type: $1" ;;
    esac
    TMP_DIR=$(mktemp -d) || fail "could not create a temporary folder"
    trap 'rm -rf "$TMP_DIR"' EXIT
    PACKAGE=$TMP_DIR/package.$1
    head -c "$((MAX_PACKAGE_BYTES + 1))" >"$PACKAGE" || fail "could not read the package"
    size=$(wc -c <"$PACKAGE")
    [ "$size" -gt 0 ] || fail "the package is empty"
    [ "$size" -le "$MAX_PACKAGE_BYTES" ] || fail "the package is too large"
}
