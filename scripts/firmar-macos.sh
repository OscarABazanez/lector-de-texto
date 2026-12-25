#!/usr/bin/env bash
# Firma Lector.app con un certificado propio de esta Mac, para que macOS reconozca cada versión como la
# misma app y conserve sus permisos de Accesibilidad y Grabación de pantalla. El Llavero sí vuelve a pedir
# la contraseña una vez por versión: sin un equipo de desarrollador, reconoce a la app por su contenido.
#   bash scripts/firmar-macos.sh /Applications/Lector.app
#
# La primera vez crea el certificado en un llavero aparte (no toca el de inicio de sesión ni lo marca
# como de confianza). Sirve sólo en esta Mac: no quita el aviso de «no se puede verificar» en otras.
# Para deshacerlo basta con borrar la carpeta: rm -r ~/Library/Application\ Support/lector-firma
set -euo pipefail
app="${1:?Falta la ruta de Lector.app}"
dir="$HOME/Library/Application Support/lector-firma"
kc="$dir/firma.keychain-db"

if [ ! -f "$kc" ]; then
  umask 077
  mkdir -p "$dir"
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' EXIT
  /usr/bin/openssl rand -hex 24 > "$dir/clave"
  cat > "$tmp/c.cnf" <<'CNF'
[req]
distinguished_name=dn
x509_extensions=v3
prompt=no
[dn]
CN=Lector (firma local)
[v3]
basicConstraints=critical,CA:false
keyUsage=critical,digitalSignature
extendedKeyUsage=critical,codeSigning
CNF
  /usr/bin/openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -keyout "$tmp/k.pem" -out "$dir/certificado.pem" -config "$tmp/c.cnf" 2>/dev/null
  /usr/bin/openssl pkcs12 -export -inkey "$tmp/k.pem" -in "$dir/certificado.pem" -out "$tmp/i.p12" -passout "file:$dir/clave" 2>/dev/null
  security create-keychain -p "$(cat "$dir/clave")" "$kc"
  security unlock-keychain -p "$(cat "$dir/clave")" "$kc"
  security import "$tmp/i.p12" -k "$kc" -P "$(cat "$dir/clave")" -T /usr/bin/codesign >/dev/null
  security set-key-partition-list -S apple-tool:,apple: -s -k "$(cat "$dir/clave")" "$kc" >/dev/null 2>&1
  echo "Certificado creado en $dir"
fi

security unlock-keychain -p "$(cat "$dir/clave")" "$kc"
id="$(/usr/bin/openssl x509 -in "$dir/certificado.pem" -noout -fingerprint -sha1 | cut -d= -f2 | tr -d :)"
codesign --force --sign "$id" --keychain "$kc" "$app"
codesign --verify --strict "$app"
codesign -d -r- "$app" 2>&1 | grep '^designated'
