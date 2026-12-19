#!/bin/sh
# Build a release of CakeFS from a tagged, clean checkout.
#
#   scripts/release.sh            build into dist/ and show the publish command
#   scripts/release.sh --publish  also create the GitHub release (only after
#                                 the owner said yes to publishing)
#
# dist/ gets, for version X (from Cargo.toml, tag vX on HEAD):
#   cakefs-X-<arch>   the program (what --update and install.sh fetch)
#   cakefs-X.tar.gz   the source (git archive), for the AUR PKGBUILD
#   cakefs.desktop, cakefs-<n>.png   menu entry and icons (install.sh)
#   SHA256SUMS                 "<sha256>  <name>" lines, read by the updater
#   PKGBUILD                   packaging/aur/PKGBUILD with version and sum
# Everything is built from `git archive` of the tag: no file outside git
# (and no path of this machine) ends up in a release.

main() {
    set -eu
    publish=no
    case "${1:-}" in
        "") ;;
        --publish) publish=yes ;;
        *) die "usage: scripts/release.sh [--publish]" ;;
    esac
    cd "$(dirname "$0")/.."

    version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
    echo "$version" | grep -Eq '^(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})$' ||
        die "Cargo.toml has no X.Y.Z version"
    tag="v$version"
    [ -z "$(git status --porcelain --untracked-files=no)" ] || die "the work tree has changes"
    git rev-parse -q --verify "refs/tags/$tag" >/dev/null || die "tag $tag does not exist"
    [ "$(git rev-parse "$tag^{commit}")" = "$(git rev-parse HEAD)" ] || die "HEAD is not $tag"

    scripts/check.sh

    arch=$(uname -m)
    name="cakefs-$version"
    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT
    git archive --prefix="$name/" "$tag" | tar -x -C "$work"
    (cd "$work/$name" && CARGO_TARGET_DIR="$work/target" cargo build --release --locked)

    rm -rf dist
    mkdir dist
    cp "$work/target/release/cakefs" "dist/$name-$arch"
    git archive --format=tar.gz --prefix="$name/" -o "dist/$name.tar.gz" "$tag"
    [ "$("./dist/$name-$arch" --version)" = "cakefs $version" ] ||
        die "the built program does not say version $version"
    extras="cakefs.desktop"
    cp "$work/$name/packaging/cakefs.desktop" dist/
    for n in 16 32 48 64 128 256 512; do
        cp "$work/$name/packaging/icons/cakefs-$n.png" dist/
        extras="$extras cakefs-$n.png"
    done
    # shellcheck disable=SC2086 # $extras is a fixed list without spaces
    (cd dist && sha256sum "$name-$arch" "$name.tar.gz" $extras >SHA256SUMS)
    # Exactly the format the updater and install.sh accept.
    if grep -Evq '^[0-9a-f]{64}  [A-Za-z0-9._-]+$' dist/SHA256SUMS; then
        die "dist/SHA256SUMS has a line in another format"
    fi
    src_sum=$(sed -n "s/^\([0-9a-f]\{64\}\)  $name\.tar\.gz\$/\1/p" dist/SHA256SUMS)
    sed -e "s/@VERSION@/$version/" -e "s/@SHA256@/$src_sum/" packaging/aur/PKGBUILD >dist/PKGBUILD

    echo "Built in dist/:"
    ls -l dist
    files="dist/$name-$arch dist/$name.tar.gz dist/SHA256SUMS"
    for f in $extras; do
        files="$files dist/$f"
    done
    if [ "$publish" = yes ]; then
        # shellcheck disable=SC2086 # $files is a fixed list without spaces
        gh release create "$tag" $files --title "CakeFS $version" --notes "CakeFS $version"
    else
        echo "To publish (only with the owner's yes):"
        echo "  gh release create $tag $files --title \"CakeFS $version\" --notes \"CakeFS $version\""
    fi
}

die() {
    echo "release.sh: $*" >&2
    exit 1
}

main "$@"
