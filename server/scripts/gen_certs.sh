#!/usr/bin/env bash
set -euo pipefail

# Generates a Private Root CA (ca.pem) and an IP-SAN Server Certificate (server.pem / server.key)
# compatible with strict Android & iOS TLS validation (X.509 v3, <= 825 days validity for iOS).
#
# Usage:
#   ./gen_certs.sh [IP_OR_HOST ...]
# Example:
#   ./gen_certs.sh 192.168.1.50 10.0.2.2

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CERT_DIR="${CERT_DIR:-${SCRIPT_DIR}/../certs}"
mkdir -p "${CERT_DIR}"

SAN_ENTRIES=("IP:127.0.0.1" "DNS:localhost")

# Auto-detect primary LAN IP if no args given
if [ "$#" -eq 0 ]; then
  LAN_IP="$(hostname -I 2>/dev/null | awk '{print $1}' || true)"
  if [ -n "${LAN_IP}" ]; then
    SAN_ENTRIES+=("IP:${LAN_IP}")
  fi
  # Always include Android emulator host loopback alias
  SAN_ENTRIES+=("IP:10.0.2.2")
else
  for target in "$@"; do
    if [[ "${target}" =~ ^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$ ]] || [[ "${target}" == *:* ]]; then
      SAN_ENTRIES+=("IP:${target}")
    else
      SAN_ENTRIES+=("DNS:${target}")
    fi
  done
fi

# Deduplicate SAN entries
SAN_LINE="$(printf "%s\n" "${SAN_ENTRIES[@]}" | awk '!seen[$0]++' | paste -sd "," -)"

echo "==> Generating TLS certificates in ${CERT_DIR}"
echo "==> Subject Alternative Names: ${SAN_LINE}"

# 1. Generate Private Root CA (keep existing CA if already present so devices stay paired)
if [ ! -f "${CERT_DIR}/ca.key" ] || [ ! -f "${CERT_DIR}/ca.pem" ]; then
  cat > "${CERT_DIR}/ca.cnf" <<EOF
[req]
distinguished_name = req_distinguished_name
x509_extensions = v3_ca
prompt = no

[req_distinguished_name]
C = VN
O = LocationTracker Local CA
CN = LocationTracker Root CA

[v3_ca]
subjectKeyIdentifier = hash
authorityKeyIdentifier = keyid:always,issuer
basicConstraints = critical, CA:true
keyUsage = critical, digitalSignature, cRLSign, keyCertSign
EOF

  openssl genrsa -out "${CERT_DIR}/ca.key" 4096
  openssl req -x509 -new -nodes -key "${CERT_DIR}/ca.key" -sha256 -days 3650 \
    -out "${CERT_DIR}/ca.pem" -config "${CERT_DIR}/ca.cnf"
  rm -f "${CERT_DIR}/ca.cnf"
  echo "==> Created new Root CA: ${CERT_DIR}/ca.pem"
else
  echo "==> Reusing existing Root CA: ${CERT_DIR}/ca.pem"
fi

# 2. Generate Server Key & CSR + Signed Server Cert (397 days — compliant with iOS/Android limits)
cat > "${CERT_DIR}/server.cnf" <<EOF
[req]
distinguished_name = req_distinguished_name
req_extensions = v3_req
prompt = no

[req_distinguished_name]
C = VN
O = LocationTracker Server
CN = location-tracker-server

[v3_req]
basicConstraints = CA:FALSE
keyUsage = critical, digitalSignature, keyEncipherment
extendedKeyUsage = serverAuth
subjectAltName = ${SAN_LINE}
EOF

openssl genrsa -out "${CERT_DIR}/server.key" 2048
openssl req -new -key "${CERT_DIR}/server.key" -out "${CERT_DIR}/server.csr" -config "${CERT_DIR}/server.cnf"
openssl x509 -req -in "${CERT_DIR}/server.csr" \
  -CA "${CERT_DIR}/ca.pem" -CAkey "${CERT_DIR}/ca.key" -CAcreateserial \
  -out "${CERT_DIR}/server.pem" -days 397 -sha256 \
  -extfile "${CERT_DIR}/server.cnf" -extensions v3_req

rm -f "${CERT_DIR}/server.csr" "${CERT_DIR}/server.cnf" "${CERT_DIR}/ca.srl"
chmod 600 "${CERT_DIR}/ca.key" "${CERT_DIR}/server.key"

echo "==> Done!"
echo "    Server cert: ${CERT_DIR}/server.pem"
echo "    Server key : ${CERT_DIR}/server.key"
echo "    Root CA    : ${CERT_DIR}/ca.pem  (import this file into the Flutter app)"
