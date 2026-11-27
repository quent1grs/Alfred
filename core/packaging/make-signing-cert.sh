#!/bin/sh
# Crée, une seule fois, un certificat de signature local « Akastan » dans le trousseau de session.
#
# Pourquoi : macOS lie l'accès au trousseau (« Toujours autoriser ») à la signature de l'application. Sans
# signature stable, chaque nouvelle version redemande l'accès. Signée avec ce certificat, Akastan.app garde
# l'autorisation d'une version à l'autre. Le certificat ne sert qu'à ce Mac (il n'est pas reconnu par Apple).
#
# Usage : sh packaging/make-signing-cert.sh
set -eu

if security find-identity -p codesigning | grep -q '"Akastan"'; then
  echo "Le certificat « Akastan » existe déjà."
  exit 0
fi

dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
cat > "$dir/cs.cnf" <<'EOF'
[req]
distinguished_name = dn
x509_extensions = ext
prompt = no
[dn]
CN = Akastan
[ext]
basicConstraints = critical,CA:false
keyUsage = critical,digitalSignature
extendedKeyUsage = critical,codeSigning
EOF
openssl req -x509 -newkey rsa:2048 -nodes -keyout "$dir/key.pem" -out "$dir/cert.pem" -days 3650 -config "$dir/cs.cnf" 2>/dev/null
pass=$(openssl rand -hex 16)
openssl pkcs12 -export -legacy -inkey "$dir/key.pem" -in "$dir/cert.pem" -name Akastan -out "$dir/akastan.p12" -passout "pass:$pass"
security import "$dir/akastan.p12" -k "$HOME/Library/Keychains/login.keychain-db" -P "$pass" -T /usr/bin/codesign
echo "Certificat « Akastan » créé. Empaquetez avec : cargo packager --release -p akastan"
