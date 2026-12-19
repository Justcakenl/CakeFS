#!/bin/sh
# Install CakeFS for this user (no root) from the newest GitHub
# release, or remove it again.
#
#   curl -fsSL <raw URL of this file> | sh
#   sh install.sh [--version X.Y.Z] [--uninstall]
#
# The program goes to ~/.local/bin/cakefs (plus the link CakeFS -> cakefs,
# so the name with capitals works too), the menu entry to
# ~/.local/share/applications/cakefs.desktop and the icon to
# ~/.local/share/icons/hicolor/<n>x<n>/apps/cakefs.png. Every file is
# checked against the release's SHA256SUMS before it is put there. An
# existing file there is only replaced (or removed) if this script
# installed it: its SHA-256 must match the one noted in
# ~/.local/share/cakefs/installed (first line: the program; then one
# "<sha256>  <place>" line per menu or icon file).
#
# Everything is inside main(), which runs on the last line: a download cut
# off halfway does nothing.

main() {
    set -eu
    umask 077

    repo="https://github.com/Justcakenl/CakeFS/releases"
    version=""
    uninstall=no
    while [ $# -gt 0 ]; do
        case "$1" in
            --version)
                [ $# -ge 2 ] || die "--version needs a version, like 0.2.0"
                version=$2
                shift 2
                ;;
            --uninstall) uninstall=yes; shift ;;
            -h | --help) usage; return 0 ;;
            *) die "unknown option: $1 (see --help)" ;;
        esac
    done

    [ "$(id -u)" != 0 ] || die "do not run this as root: it installs for your own user"
    case "${HOME:-}" in
        /*) ;;
        *) die "HOME is not set to an absolute folder" ;;
    esac
    bindir="$HOME/.local/bin"
    dest="$bindir/cakefs"
    alias="$bindir/CakeFS"
    datadir="${XDG_DATA_HOME:-$HOME/.local/share}"
    case "$datadir" in
        /*) ;;
        *) datadir="$HOME/.local/share" ;;
    esac
    marker="$datadir/cakefs/installed"
    extras="desktop 16 32 48 64 128 256 512"

    if [ "$uninstall" = yes ]; then
        remove
        return 0
    fi

    case "$version" in
        "") base="$repo/latest/download/" ;;
        *)
            echo "$version" | grep -Eq '^(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})$' ||
                die "not a version: $version (expected X.Y.Z)"
            base="$repo/download/v$version/"
            ;;
    esac
    proto="=https"
    if [ -n "${CAKEFS_RELEASE_URL:-}" ]; then
        # Tests only: a local release folder, never another server.
        case "$CAKEFS_RELEASE_URL" in
            file:///*/) base=$CAKEFS_RELEASE_URL; proto="=file" ;;
            *) die "CAKEFS_RELEASE_URL may only be a file:/// folder ending in /" ;;
        esac
    fi

    arch=$(uname -m)
    case "$arch" in
        x86_64 | aarch64) ;;
        *) die "no release for this processor ($arch)" ;;
    esac
    for tool in curl sha256sum grep mktemp timeout; do
        command -v "$tool" >/dev/null 2>&1 || die "$tool is needed"
    done

    if [ -e "$dest" ] || [ -L "$dest" ]; then
        own_install || die "$dest exists and was not installed by this script; nothing changed (remove it yourself first)"
    fi
    for x in $extras; do
        extra "$x"
        if [ -e "$datadir/$rel" ] || [ -L "$datadir/$rel" ]; then
            own_extra || die "$datadir/$rel exists and was not installed by this script; nothing changed (remove it yourself first)"
        fi
    done

    mkdir -p "$bindir"
    mkdir -p "$datadir/cakefs"
    sums=$(mktemp "$bindir/.cakefs-install.XXXXXX")
    new=$(mktemp "$bindir/.cakefs-install.XXXXXX")
    note=$(mktemp "$datadir/cakefs/.installed.XXXXXX")
    stage=$(mktemp -d "$datadir/cakefs/.install.XXXXXX")
    trap 'rm -f "$sums" "$new" "$note" "$stage"/x*; rmdir "$stage" 2>/dev/null || true' EXIT
    trap 'exit 1' INT TERM HUP

    fetch "${base}SHA256SUMS" "$sums" 65536
    pattern="^[0-9a-f]{64}  cakefs-(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})-$arch\$"
    [ "$(grep -Ec "$pattern" "$sums" || true)" = 1 ] ||
        die "SHA256SUMS must list exactly one program for $arch; nothing changed"
    line=$(grep -E "$pattern" "$sums")
    sha=${line%%  *}
    name=${line#*  }
    got=${name#cakefs-}
    got=${got%-"$arch"}
    if [ -n "$version" ] && [ "$got" != "$version" ]; then
        die "the release has $got, not $version; nothing changed"
    fi

    echo "Downloading $name…"
    fetch "$base$name" "$new" 67108864
    [ "$(sha256sum <"$new" | cut -d' ' -f1)" = "$sha" ] ||
        die "the download does not match SHA256SUMS; nothing changed"
    chmod 755 "$new"
    said=$(timeout 5 "$new" --version 2>/dev/null </dev/null || true)
    [ "$said" = "cakefs $got" ] ||
        die "the new program does not say version $got; nothing changed"

    # The menu entry and the icons: each listed once, each checked.
    echo "$sha" >"$note"
    chmod 600 "$note"
    for x in $extras; do
        extra "$x"
        re=$(echo "$file" | sed 's/\./\\./g')
        [ "$(grep -Ec "^[0-9a-f]{64}  $re\$" "$sums" || true)" = 1 ] ||
            die "SHA256SUMS must list $file exactly once; nothing changed"
        want=$(grep -E "^[0-9a-f]{64}  $re\$" "$sums" | cut -d' ' -f1)
        fetch "$base$file" "$stage/x$x" 1048576
        [ "$(sha256sum <"$stage/x$x" | cut -d' ' -f1)" = "$want" ] ||
            die "$file does not match SHA256SUMS; nothing changed"
        chmod 644 "$stage/x$x"
        echo "$want  $rel" >>"$note"
    done

    for x in $extras; do
        extra "$x"
        mkdir -p "$(dirname "$datadir/$rel")"
        mv -f "$stage/x$x" "$datadir/$rel"
    done
    mv -f "$new" "$dest"
    mv -f "$note" "$marker"
    icon_cache
    echo "Installed cakefs $got in $dest, with a menu entry and an icon"
    # The second name, only a convenience: `ln` never replaces anything, and
    # something else under that name is kept (it never stops the install).
    # -T: a folder CakeFS that appeared meanwhile gets no link put inside it.
    if [ ! -e "$alias" ] && [ ! -L "$alias" ]; then
        ln -sT cakefs "$alias" 2>/dev/null || true
    fi
    if own_alias; then
        echo "CakeFS works too: $alias -> cakefs"
    elif ! same_name; then
        echo "Kept $alias: it is not this script's link to cakefs; use cakefs"
    fi
    case ":${PATH:-}:" in
        *":$bindir:"*) ;;
        *) echo "Note: $bindir is not in your PATH; add it to run cakefs by name." ;;
    esac
}

usage() {
    echo "Usage: install.sh [--version X.Y.Z] [--uninstall]"
    echo "Installs cakefs in ~/.local/bin for this user, with a menu entry and an"
    echo "icon in ~/.local/share, every file checked with SHA-256."
}

die() {
    echo "install.sh: $*" >&2
    exit 1
}

# curl with fixed arguments: https only (tests: file), also after a
# redirect (GitHub sends a release file from another host), at most 5 of
# them, TLS 1.2+, a time and size limit. Where it ends must pass allowed_end.
fetch() {
    end=$(curl --proto "$proto" --tlsv1.2 -fsS -L --proto-redir "$proto" --max-redirs 5 \
        --max-time 120 --max-filesize "$3" -w '%{url_effective}' -o "$2" "$1") ||
        die "download of $1 failed; nothing changed"
    allowed_end "$end" || die "download of $1 ended at $end, not at GitHub; nothing changed"
}

# $1 may be where a download ended: in tests (file) a file:/// URL; else
# https on github.com or *.githubusercontent.com, without a user, a port or
# odd characters.
allowed_end() {
    if [ "$proto" = "=file" ]; then
        case $1 in file:///*) return 0 ;; esac
        return 1
    fi
    host=${1#https://}
    [ "$host" != "$1" ] || return 1
    host=${host%%[/?#]*}
    case $host in
        "" | *[!a-z0-9.-]*) return 1 ;;
        github.com | ?*.githubusercontent.com) return 0 ;;
    esac
    return 1
}

# The file at $dest is the one this script installed last.
own_install() {
    [ -f "$dest" ] && [ ! -L "$dest" ] && [ -f "$marker" ] || return 1
    [ "$(sha256sum <"$dest" | cut -d' ' -f1)" = "$(head -n 1 "$marker")" ]
}

# $alias is this script's link: a symbolic link whose target is exactly
# `cakefs` (next to it).
own_alias() {
    [ -L "$alias" ] && [ "$(readlink "$alias")" = cakefs ]
}

# On a folder that ignores case, CakeFS is cakefs itself: nothing to add.
same_name() {
    [ ! -L "$alias" ] && [ "$alias" -ef "$dest" ]
}

# Release file name ($file) and place under $datadir ($rel) of extra $1.
extra() {
    case "$1" in
        desktop) file=cakefs.desktop; rel=applications/cakefs.desktop ;;
        *) file="cakefs-$1.png"; rel="icons/hicolor/${1}x$1/apps/cakefs.png" ;;
    esac
}

# The file at $datadir/$rel is the one this script installed last.
own_extra() {
    [ -f "$datadir/$rel" ] && [ ! -L "$datadir/$rel" ] && [ -f "$marker" ] || return 1
    grep -Fxq -- "$(sha256sum <"$datadir/$rel" | cut -d' ' -f1)  $rel" "$marker"
}

# An icon cache that is already there must learn about the change (else it
# hides the icon); none is made where there was none.
icon_cache() {
    if [ -f "$datadir/icons/hicolor/icon-theme.cache" ] &&
        command -v gtk-update-icon-cache >/dev/null 2>&1; then
        gtk-update-icon-cache -q -t "$datadir/icons/hicolor" || true
    fi
}

remove() {
    if [ ! -e "$dest" ] && [ ! -L "$dest" ]; then
        echo "cakefs is not installed in $dest"
        return 0
    fi
    own_install || die "$dest was not installed by this script; nothing removed"
    for x in $extras; do
        extra "$x"
        if own_extra; then
            rm -f "$datadir/$rel"
        elif [ -e "$datadir/$rel" ] || [ -L "$datadir/$rel" ]; then
            echo "Kept $datadir/$rel: it was not installed by this script"
        fi
    done
    if own_alias; then
        rm -f "$alias"
    elif { [ -e "$alias" ] || [ -L "$alias" ]; } && ! same_name; then
        echo "Kept $alias: it is not this script's link to cakefs"
    fi
    rm -f "$dest" "$marker"
    icon_cache
    echo "Removed $dest and its menu entry and icon"
}

main "$@"
