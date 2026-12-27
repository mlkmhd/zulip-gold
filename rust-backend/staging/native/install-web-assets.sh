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
release=$(basename -- "$staging")
link="$staging.link"
cleanup() {
    current=$(readlink -- "$destination/current" 2>/dev/null || true)
    if [ "$current" != "$release" ]; then
        rm -rf -- "$staging"
    fi
    rm -f -- "$link"
}
trap cleanup EXIT
set -- templates static
for directory in locale licenses policies; do
    if [ -e "$source/$directory" ] || [ -L "$source/$directory" ]; then
        set -- "$@" "$directory"
    fi
done
for directory do
    if [ -L "$source/$directory" ] \
            || [ ! -d "$source/$directory" ] \
            || [ -n "$(find "$source/$directory" ! -type d ! -type f -print -quit)" ]; then
        echo "Web asset packages may contain only regular files and directories" >&2
        exit 1
    fi
    cp -R -- "$source/$directory" "$staging/"
done
sed -i "s|/static/webpack-bundles/|/static/native-web/$release/webpack-bundles/|g" \
    "$staging/templates/app.html" "$staging/templates/app-classic.html"
find "$staging" -type d -exec chmod 755 {} +
find "$staging" -type f -exec chmod 644 {} +
ln -s -- "$release" "$link"
mv -Tf -- "$link" "$destination/current"
trap - EXIT
