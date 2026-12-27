#!/bin/sh
set -eu

source=${1:?Pass the exported web asset package}
destination=${2:?Pass the native web asset directory}
if [ ! -s "$source/templates/app.html" ] || [ ! -s "$source/templates/app-classic.html" ] \
        || [ ! -d "$source/static/webpack-bundles" ]; then
    echo "Expected an exported Zulip web asset package" >&2
    exit 1
fi

umask 022
install -d -m 755 "$destination"
staging=$(mktemp -d "$destination/release.XXXXXXXX")
link="$staging.link"
cleanup() {
    current=$(readlink -- "$destination/current" 2>/dev/null || true)
    if [ "$current" != "$(basename -- "$staging")" ]; then
        rm -rf -- "$staging"
    fi
    rm -f -- "$link"
}
trap cleanup EXIT
for directory in templates static; do
    if [ -L "$source/$directory" ] \
            || [ -n "$(find "$source/$directory" ! -type d ! -type f -print -quit)" ]; then
        echo "Web asset packages may contain only regular files and directories" >&2
        exit 1
    fi
    cp -R -- "$source/$directory" "$staging/"
done
find "$staging" -type d -exec chmod 755 {} +
find "$staging" -type f -exec chmod 644 {} +
ln -s -- "$(basename -- "$staging")" "$link"
mv -Tf -- "$link" "$destination/current"
trap - EXIT
