#!/bin/sh
# Fails if a translation would ship wrong text:
#  - any po/*.po has fuzzy entries (msgfmt drops them silently, but they
#    usually mean msgmerge guessed a translation from a different string);
#  - po/en.po has an msgstr that differs from its msgid (English is the
#    source language, so its catalog must be the identity).
set -eu
cd "$(dirname "$0")"
status=0
for po in *.po; do
    fuzzy=$(msgattrib --only-fuzzy --no-obsolete "$po" | grep -c '^msgid ' || true)
    if [ "$fuzzy" -gt 0 ]; then
        echo "$po: $((fuzzy - 1)) fuzzy entries (msgattrib --only-fuzzy $po)" >&2
        status=1
    fi
    if ! msgfmt --check -o /dev/null "$po"; then
        status=1
    fi
done
# One line per entry: msgid<TAB>msgstr (plurals: msgid_plural / msgstr[1]).
mismatches=$(msgcat --no-wrap --no-location en.po | awk '
    function value(line) { sub(/^[^"]*/, "", line); return line }
    /^msgid /        { id = value($0); next }
    /^msgid_plural / { plural = value($0); next }
    /^msgstr /       { if (id != "\"\"" && value($0) != id) print id " -> " value($0); next }
    /^msgstr\[0\] /  { if (value($0) != id) print id " -> " value($0); next }
    /^msgstr\[1\] /  { if (value($0) != plural) print plural " -> " value($0); next }
')
if [ -n "$mismatches" ]; then
    echo "en.po: msgstr differs from msgid (regenerate it with: make po):" >&2
    echo "$mismatches" >&2
    status=1
fi
exit $status
