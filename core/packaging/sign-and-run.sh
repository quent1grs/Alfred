#!/bin/sh
# Lanceur de `cargo run` / `cargo test` sur macOS : signe l'exécutable avec le certificat local « Akastan »
# (packaging/make-signing-cert.sh) avant de le lancer. La signature reste la même d'une compilation à l'autre :
# l'accès au trousseau accordé une fois (« Toujours autoriser ») n'est plus redemandé.
# Sans certificat, l'exécutable est lancé tel quel.
exe="$1"
if security find-identity -p codesigning 2>/dev/null | grep -q '"Akastan"'; then
  codesign --force --sign Akastan --identifier fr.akastan.alfred "$exe" 2>/dev/null
fi
exec "$@"
