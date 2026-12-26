# Shared by the tuxhub admin helpers. pkexec runs a helper as root with a
# clean environment. A helper accepts only fixed words and package names,
# runs programs by their full path and never hands an argument to a shell.

PATH=/usr/sbin:/usr/bin:/sbin:/bin
export PATH
umask 077
# Never the caller's folder: package managers take some names for files in it.
cd / || exit 1

# Folder of the package managers.
BIN=/usr/bin
# Largest package accepted on standard input (1 GiB).
MAX_PACKAGE_BYTES=1073741824

fail() {
    printf 'tuxhub: %s\n' "$*" >&2
    exit 2
}

# A package name: letters, digits and . _ + -, not starting with -, no "..".
# Also not ending with - (apt-get removes such a package) or like a file.
check_name() {
    case $1 in
    '' | -* | *- | . | *..* | *.rpm | *.deb | *[!A-Za-z0-9._+-]*) fail "invalid package name: $1" ;;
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

# apt-get takes "name+" for "install name" and a name with a dot that no
# package has for a pattern. Such names must belong to a package exactly:
# an installed one ($1 = installed) or one of the repositories (known).
check_apt_names() {
    where=$1
    shift
    for name in "$@"; do
        case $name in
        *+ | *.*) ;;
        *) continue ;;
        esac
        case $where in
        installed) "$BIN/dpkg-query" -W -- "$name" >/dev/null 2>&1 ;;
        known) "$BIN/apt-cache" pkgnames "$name" 2>/dev/null | grep -qxF -- "$name" ;;
        *) false ;;
        esac || fail "no such package: $name"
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
