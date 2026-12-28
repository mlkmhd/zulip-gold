#!/bin/bash
# Render both native app entrypoints without a frontend build or Python runtime.
set -euo pipefail

exporter=$(realpath "${1:?Pass the path to the Rust web asset exporter}")
repository=$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd)
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
source="$scratch/source"
output="$scratch/export"
mkdir -p "$source/static/webpack-bundles/files" "$source/static/generated/emoji/images/emoji/unicode" "$source/locale/fa"
ln -s "$repository/templates" "$source/templates"
ln -s "$repository/docs" "$source/docs"
ln -s "$repository/static/images" "$source/static/images"
ln -s "$repository/static/audio" "$source/static/audio"
cat >"$source/webpack-stats-production.json" <<'JSON'
{
    "status": "done",
    "chunks": {"app": ["common.css", "modern.js"], "app-classic": ["common.css", "classic.js"]},
    "assets": {"common.css": {}, "modern.js": {}, "classic.js": {}, "files/font.woff2?digest": {}}
}
JSON
for asset in common.css modern.js classic.js files/font.woff2; do
    printf '%s\n' "$asset" >"$source/static/webpack-bundles/$asset"
done
printf '{}\n' >"$source/static/generated/emoji/emoji_api.json"
cp "$repository/static/images/favicon.png" "$source/static/generated/emoji/images/emoji/unicode/zulip.png"
printf '%s\n' '{"name_map":[{"locale":"fa","code":"fa","name":"Persian"}]}' \
    >"$source/locale/language_name_map.json"
printf '%s\n' '{"translations":{"hello":"سلام"}}' >"$source/locale/fa/translations.json"
printf '%s\n' '{"domains":["disposable.example.test"]}' >"$scratch/disposable-domains.json"

"$exporter" "$source" "$output" --signup-domain-policy "$scratch/disposable-domains.json"
grep -Fq 'src="/static/webpack-bundles/modern.js"' "$output/templates/app.html"
grep -Fq 'src="/static/webpack-bundles/classic.js"' "$output/templates/app-classic.html"
for template in "$output/templates/"*.html; do
    grep -Fq '{"native": "ZULIP_NATIVE_PAGE_PARAMS"}' "$template"
    grep -Fq 'nonce="ZULIP_NATIVE_CSP_NONCE"' "$template"
    grep -Fq 'value="ZULIP_NATIVE_CSRF_TOKEN"' "$template"
    grep -Fq 'href="/static/webpack-bundles/common.css"' "$template"
done
cmp "$source/static/webpack-bundles/files/font.woff2" "$output/static/webpack-bundles/files/font.woff2"
cmp "$source/locale/fa/translations.json" "$output/locale/fa/translations.json"
cmp "$scratch/disposable-domains.json" "$output/policies/signup-domains.json"
sh "$repository/rust-backend/staging/native/install-web-assets.sh" "$output" "$scratch/installed"
release=$(readlink "$scratch/installed/current")
grep -Fq "/static/native-web/$release/webpack-bundles/modern.js" "$scratch/installed/current/templates/app.html"
grep -Fq "/static/native-web/$release/webpack-bundles/classic.js" "$scratch/installed/current/templates/app-classic.html"

mkdir "$scratch/existing"
if "$exporter" "$source" "$scratch/existing" >"$scratch/error" 2>&1; then
    echo 'Expected the exporter to refuse an existing destination.' >&2
    exit 1
fi
test -z "$(ls -A "$scratch/existing")"

rm "$source/static/webpack-bundles/files/font.woff2"
ln -s ../modern.js "$source/static/webpack-bundles/files/font.woff2"
if "$exporter" "$source" "$scratch/linked" >"$scratch/error" 2>&1; then
    echo 'Expected the exporter to refuse a linked Webpack asset.' >&2
    exit 1
fi
grep -Fq 'Unexpected linked webpack asset' "$scratch/error"
test ! -e "$scratch/linked"

echo 'The Rust web asset exporter rendered both entrypoints and preserved the package boundaries.'
