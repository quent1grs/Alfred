#!/bin/sh
# Installe le noyau d'Akastan (akastand) sur un serveur Linux sans écran, en service systemd.
#
#   sudo sh install.sh [--binaire ./akastand] [--with-browser]
#
# - Utilisateur système « akastand » sans shell, données dans /var/lib/akastand (0700).
# - Clé du coffre chiffrée par systemd-creds (puce TPM si présente) ; sinon fichier vault.key (0600) créé par le
#   noyau dans /var/lib/akastand.
# - Navigateur d'Alfred : absent par défaut. --with-browser installe Chromium (paquet du système).
# - Relancer le script met à jour le binaire et l'unité, sans toucher aux données ni à la clé.
set -eu

BIN=./akastand
BROWSER=0
while [ $# -gt 0 ]; do
    case "$1" in
        --binaire|--binary) BIN="$2"; shift 2 ;;
        --with-browser) BROWSER=1; shift ;;
        -h|--help) sed -n '2,11p' "$0"; exit 0 ;;
        *) echo "option inconnue : $1" >&2; exit 2 ;;
    esac
done

HERE=$(cd "$(dirname "$0")" && pwd)
DATA=/var/lib/akastand
ETC=/etc/akastand
CRED=$ETC/vault-key.cred
DROPIN=/etc/systemd/system/akastand.service.d

[ "$(id -u)" -eq 0 ] || { echo "à lancer en root (sudo)" >&2; exit 1; }
command -v systemctl >/dev/null || { echo "systemd est nécessaire" >&2; exit 1; }
[ -x "$BIN" ] || { echo "binaire introuvable : $BIN (--binaire)" >&2; exit 1; }

echo "1/6 Utilisateur akastand"
if ! id akastand >/dev/null 2>&1; then
    useradd --system --user-group --home-dir "$DATA" --no-create-home --shell /usr/sbin/nologin akastand
fi
install -d -m 0700 -o akastand -g akastand "$DATA"

echo "2/6 Binaire et unité"
install -m 0755 "$BIN" /usr/local/bin/akastand
install -m 0644 "$HERE/akastand.service" /etc/systemd/system/akastand.service
install -d -m 0750 -o root -g akastand "$ETC"
if [ ! -f "$ETC/akastand.env" ]; then
    cat > "$ETC/akastand.env" <<EOF
AKASTAN_DATA=$DATA
AKASTAN_VAULT=file
# adresse d'écoute (IP seule : port 47470) ; 0.0.0.0 = toutes les interfaces
AKASTAN_BIND=0.0.0.0
# navigateur d'Alfred : chemin de Chromium s'il n'est pas dans /usr/bin
#AKASTAN_CHROMIUM_PATH=/usr/bin/chromium
EOF
    chmod 0640 "$ETC/akastand.env"
    chgrp akastand "$ETC/akastand.env"
fi

echo "3/6 Clé du coffre"
existing_vault=$(find "$DATA" -name vault.bin 2>/dev/null | head -n 1)
if [ -f "$CRED" ]; then
    echo "    clé systemd-creds déjà en place"
elif [ -n "$existing_vault" ]; then
    echo "    coffre existant avec sa clé vault.key : conservé tel quel"
elif command -v systemd-creds >/dev/null 2>&1 \
    && head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' | systemd-creds encrypt --name=akastan-vault-key - "$CRED" 2>/dev/null \
    && systemd-run --quiet --wait --pipe --collect -p LoadCredentialEncrypted=akastan-vault-key:"$CRED" \
        sh -c 'test -s "$CREDENTIALS_DIRECTORY/akastan-vault-key"' >/dev/null 2>&1; then
    # chiffrée ET lisible par un service : certains conteneurs chiffrent mais ne montent pas les identifiants
    chmod 0600 "$CRED"
    echo "    clé chiffrée par systemd-creds : $CRED"
else
    rm -f "$CRED"
    echo "    systemd-creds indisponible : clé dans un fichier vault.key (0600) créé par le noyau dans $DATA"
fi
install -d -m 0755 "$DROPIN"
if [ -f "$CRED" ]; then
    printf '[Service]\nLoadCredentialEncrypted=akastan-vault-key:%s\n' "$CRED" > "$DROPIN/vault-key.conf"
else
    rm -f "$DROPIN/vault-key.conf"
fi

echo "4/6 Commande d'administration"
cat > /usr/local/sbin/akastand-admin <<'EOF'
#!/bin/sh
# Commande du noyau avec la même identité, les mêmes réglages et la même clé de coffre que le service.
#   akastand-admin pair                     code d'appairage d'un appareil (10 min)
#   akastand-admin admin promote <e-mail>   rendre un compte administrateur
#   akastand-admin devices                  appareils appairés
set -eu
[ "$(id -u)" -eq 0 ] || { echo "à lancer en root (sudo)" >&2; exit 1; }
set -- -p User=akastand -p Group=akastand -p UMask=0077 -p EnvironmentFile=-/etc/akastand/akastand.env /usr/local/bin/akastand "$@"
[ -f /etc/akastand/vault-key.cred ] && set -- -p LoadCredentialEncrypted=akastan-vault-key:/etc/akastand/vault-key.cred "$@"
exec systemd-run --quiet --pipe --wait --collect --service-type=exec "$@"
EOF
chmod 0755 /usr/local/sbin/akastand-admin

echo "5/6 Navigateur d'Alfred"
if [ "$BROWSER" -eq 1 ]; then
    if command -v apt-get >/dev/null; then
        DEBIAN_FRONTEND=noninteractive apt-get install -y -q chromium
    elif command -v dnf >/dev/null; then
        dnf install -y chromium
    else
        echo "    installez Chromium avec le gestionnaire de paquets, puis réglez AKASTAN_CHROMIUM_PATH" >&2
    fi
else
    echo "    non installé (--with-browser pour l'ajouter) : Alfred le signale indisponible"
fi

echo "6/6 Démarrage"
systemctl daemon-reload
systemctl enable akastand.service >/dev/null
systemctl restart akastand.service
sleep 2
systemctl --no-pager --lines=0 status akastand.service || true

cat <<EOF

Noyau installé. Ensuite :
  1. Pare-feu (facultatif, connexion directe) : ouvrir UDP 47470 entrant.
  2. Premier appareil : sudo akastand-admin pair   puis saisir le code dans Alfred (« Rejoindre le serveur »).
  3. Le premier compte créé devient administrateur. Accès perdu : sudo akastand-admin admin promote <e-mail>
  Journal : journalctl -u akastand -f
EOF
