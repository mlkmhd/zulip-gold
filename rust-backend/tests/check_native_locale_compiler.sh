#!/bin/bash
# Verify native locale metadata and optional GNU gettext catalog publication.
set -euo pipefail

compiler=$(realpath "${1:?Pass the path to the native locale compiler}")
mode=${2:-metadata-only}
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
locale="$scratch/locale/de"
mkdir -p "$locale/LC_MESSAGES"
cat >"$locale/LC_MESSAGES/django.po" <<'PO'
msgid ""
msgstr ""
"Project-Id-Version: native locale fixture\n"
"Language-Team: German <fixtures@example.test>\n"
"Language: de\n"
"MIME-Version: 1.0\n"
"Content-Type: text/plain; charset=UTF-8\n"
"Content-Transfer-Encoding: 8bit\n"
"Plural-Forms: nplurals=2; plural=(n != 1);\n"

msgid "Welcome"
msgstr "Willkommen"

#, fuzzy
msgid "Pending"
msgstr "Ausstehend"

msgid "Untranslated"
msgstr ""

#~ msgid "Removed"
#~ msgstr "Entfernt"
PO
printf '%s\n' '{"Ready":"Bereit","Untouched":""}' >"$locale/translations.json"

"$compiler" "$scratch" --metadata-only
test ! -e "$locale/LC_MESSAGES/django.mo"
cmp "$scratch/locale/language_options.json" - <<'JSON'
{
  "languages": [
    {
      "code": "de",
      "locale": "de",
      "name": "German",
      "name_local": "Deutsch",
      "percent_translated": 50
    },
    {
      "code": "en",
      "locale": "en",
      "name": "English",
      "name_local": "English"
    }
  ]
}
JSON
cmp "$scratch/locale/language_name_map.json" - <<'JSON'
{
  "name_map": [
    {
      "code": "de",
      "locale": "de",
      "name": "Deutsch",
      "percent_translated": 50
    },
    {
      "code": "en",
      "locale": "en",
      "name": "English"
    }
  ]
}
JSON

if [ "$mode" = full ]; then
    "$compiler" "$scratch"
    msgfmt --check-format -o "$scratch/reference.mo" "$locale/LC_MESSAGES/django.po"
    cmp "$locale/LC_MESSAGES/django.mo" "$scratch/reference.mo"
fi

echo 'The native locale compiler preserved language names, ordering and translation counts.'
