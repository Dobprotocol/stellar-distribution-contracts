#!/usr/bin/env bash
#
# End-to-end en Stellar TESTNET de las pools con permisos en los trades y de las
# que envuelven un token que ya existe. El splitter es el v2.2 que ya corre en
# mainnet (mismo hash), sin cambios: la regla vive en el token de participacion.
#
#   bash scripts/e2e_testnet_permissioned.sh
#
# Requiere las identidades ptperm-admin / ptperm-a / ptperm-b financiadas por
# friendbot. El vencimiento del bloqueo no se prueba aca (el minimo es un dia):
# esta cubierto en cargo con ledger.timestamp.
#
# Desde pt-v0.5.0 (AUDIT 2026-12 B-7) el token no tiene initialize: todo va en el
# constructor, en la misma transaccion del deploy (`deploy_token`). Sin --manager
# ni --rules el token queda abierto.
set -u
NET=testnet
SPLITTER_HASH=d44440248f702aab7dfcd9751437b2f058653d49aa8a9154dde438125953d8a6
WASM=target/wasm32v1-none/release/participation_token.wasm
FOREVER=18446744073709551615
M=ptperm-admin A=ptperm-a B=ptperm-b
MA=$(stellar keys address $M) AA=$(stellar keys address $A) BA=$(stellar keys address $B)
PASS=0 FAIL=0 OUT="" RES=""

ok()  { echo "  ✅ $1"; PASS=$((PASS + 1)); }
bad() { echo "  ❌ $1"; FAIL=$((FAIL + 1)); }
check() { if [ "$2" = "$3" ]; then ok "$1 ($2)"; else bad "$1: esperaba '$3', obtuve '$2'"; fi; }
# El RPC publico corta pedidos de vez en cuando: eso no dice nada del contrato.
run() {
    local i st
    for i in 1 2 3 4; do
        OUT=$(stellar contract invoke --no-cache --fee 10000000 --id "$1" --source "$2" --network $NET -- "${@:3}" 2>&1); st=$?
        RES=$(printf '%s' "$OUT" | tail -1 | tr -d '"')
        [ $st -eq 0 ] && return 0
        case "$OUT" in *timeout*|*Networking*|*"error sending request"*|*503*|*TxBadSeq*|*"queue full"*) sleep 6 ;; *) return $st ;; esac
    done
    return $st
}
must() { local l=$1; shift; if run "$@"; then ok "$l"; else bad "$l — $(printf '%s' "$OUT" | grep -v '^$' | tail -3 | cut -c1-300 | tr '\n' ' ')"; fi; }
refused() {
    local l=$1 code=$2; shift 2
    if run "$@"; then bad "$l: paso sin error (esperaba #$code)"
    elif [[ "$OUT" == *"#$code)"* ]]; then ok "$l -> #$code"
    else bad "$l: esperaba #$code — $(printf '%s' "$OUT" | tail -3 | cut -c1-300 | tr '\n' ' ')"; fi
}
deploy() { stellar contract deploy --no-cache --fee 10000000 --wasm-hash "$1" --source $M --network $NET 2>/dev/null | tail -1; }
# deploy_token <hash> <constructor args...>
deploy_token() { local h=$1; shift; stellar contract deploy --no-cache --fee 10000000 --wasm-hash "$h" --source $M --network $NET -- "$@" 2>/dev/null | tail -1; }
bal() { run "$1" $M balance --id "$2"; }

HASH=$(sha256sum $WASM | cut -d' ' -f1)
stellar contract upload --no-cache --fee 10000000 --wasm $WASM --source $M --network $NET >/dev/null 2>&1
echo "token: $HASH"

echo "[1] token de pago y pool con permisos: bloqueo de 1 dia, maximo 4 titulares"
USD=$(deploy_token "$HASH" --admin "$MA" --decimal 0 --name TUSD --symbol TUSD)
check "USD de prueba desplegado" "${USD:0:1}" C
for w in "$MA" "$AA" "$BA"; do must "fondear ${w:0:5}" "$USD" $M mint --to "$w" --amount 1000000; done
# Cuentan todos los que tienen shares salvo la pool: emisor, A, B y su cliente.
POOL=$(deploy $SPLITTER_HASH)
TOK=$(deploy_token "$HASH" --admin "$POOL" --decimal 0 --name Pool --symbol POOL \
    --manager "\"$MA\"" --rules '{"regime":"us_reg_d_506c","lockup":86400,"max_holders":4}')
check "token con reglas desplegado" "${TOK:0:1}" C
must "init de la pool" "$POOL" $M init --admin "$MA" --mutable true --participation_token "$TOK" \
    --shares "[{\"shareholder\":\"$MA\",\"share\":\"10000\"}]"
echo "  pool $POOL  token $TOK"

echo "[2] compra en el marketplace"
must "el emisor publica 5000" "$POOL" $M list_shares_for_sale --seller "$MA" --shares_amount 5000 --price_per_share 10 --payment_token "$USD"
refused "compra sin aprobacion" 101 "$POOL" $A buy_shares --buyer "$AA" --seller "$MA" --shares_amount 1000
must "aprobar a A por 60 s" "$TOK" $M set_approval --operator "$MA" --accounts "[\"$AA\"]" --until $(($(date +%s) + 60))
must "A compra 1000" "$POOL" $A buy_shares --buyer "$AA" --seller "$MA" --shares_amount 1000
run "$TOK" $M locked_of --account "$AA"; check "lo comprado queda bloqueado" "$RES" 1000
refused "A revende antes de tiempo" 106 "$POOL" $A list_shares_for_sale --seller "$AA" --shares_amount 10 --price_per_share 10 --payment_token "$USD"
refused "A transfiere por fuera" 106 "$TOK" $A transfer --from "$AA" --to "$MA" --amount 10
sleep 65
refused "aprobacion vencida" 101 "$POOL" $A buy_shares --buyer "$AA" --seller "$MA" --shares_amount 1

echo "[3] distribuidores y tope"
refused "A no es distribuidor" 103 "$TOK" $A set_approval --operator "$AA" --accounts "[\"$BA\"]" --until $FOREVER
must "B es distribuidor" "$TOK" $M set_distributor --account "$BA" --enabled true
C=$(stellar keys address deployer)
must "B aprueba a su cliente" "$TOK" $B set_approval --operator "$BA" --accounts "[\"$C\"]" --until $FOREVER
refused "B no toca aprobaciones ajenas" 104 "$TOK" $B set_approval --operator "$BA" --accounts "[\"$AA\"]" --until $FOREVER
must "B recibe 500 para vender" "$TOK" $M transfer --from "$MA" --to "$BA" --amount 500
must "B vende 200 a su cliente" "$TOK" $B transfer --from "$BA" --to "$C" --amount 200
run "$TOK" $M holder_count; check "titulares (el distribuidor tambien cuenta)" "$RES" 4
D=$(stellar keys address sh1)
must "aprobar a un tercero" "$TOK" $M set_approval --operator "$MA" --accounts "[\"$D\"]" --until $FOREVER
refused "no cabe un quinto titular" 107 "$TOK" $M transfer --from "$MA" --to "$D" --amount 1
must "B deja de ser distribuidor" "$TOK" $M set_distributor --account "$BA" --enabled false
refused "su cliente ya no puede recibir" 101 "$TOK" $M transfer --from "$MA" --to "$C" --amount 1
refused "aprobacion con fecha pasada" 116 "$TOK" $M set_approval --operator "$MA" --accounts "[\"$D\"]" --until 1

echo "[4] los pagos siguen igual, tambien para quien ya no esta aprobado"
must "depositar 100000" "$USD" $M transfer --from "$MA" --to "$POOL" --amount 100000
must "abrir la ronda" "$POOL" $M create_distribution --token_address "$USD"
bal "$USD" "$AA"; BEFORE=$RES
must "A cobra" "$POOL" $A claim --shareholder "$AA" --round_id 0
bal "$USD" "$AA"; check "A cobro 10% menos comision" "$((RES - BEFORE))" 9950

echo "[5] pool sobre un token que ya existe (1 share = 5 unidades)"
ASSET=$(deploy_token "$HASH" --admin "$MA" --decimal 0 --name Asset --symbol AST)
check "activo existente desplegado" "${ASSET:0:1}" C
must "el emisor tiene 60000" "$ASSET" $M mint --to "$MA" --amount 60000
WPOOL=$(deploy $SPLITTER_HASH)
WTOK=$(deploy_token "$HASH" --admin "$WPOOL" --decimal 0 --name WPool --symbol WPOOL \
    --manager "\"$MA\"" --rules '{"regime":"us_reg_s","lockup":0,"max_holders":0}' --backing "{\"underlying\":\"$ASSET\",\"lot_size\":\"5\"}")
check "wrapper con reglas desplegado" "${WTOK:0:1}" C
SH="[{\"shareholder\":\"$MA\",\"share\":\"8000\"},{\"shareholder\":\"$AA\",\"share\":\"2000\"}]"
refused "init sin respaldo" 110 "$WPOOL" $M init --admin "$MA" --mutable true --participation_token "$WTOK" --shares "$SH"
must "depositar 50000" "$ASSET" $M transfer --from "$MA" --to "$WTOK" --amount 50000
must "init con respaldo" "$WPOOL" $M init --admin "$MA" --mutable true --participation_token "$WTOK" --shares "$SH"
echo "  pool $WPOOL  wrapper $WTOK  activo $ASSET"
refused "A no puede canjear todavia" 109 "$WTOK" $A unwrap --from "$AA" --shares 100
must "el emisor canjea 1000" "$WTOK" $M unwrap --from "$MA" --shares 1000
refused "no se envuelve sobre el total" 112 "$WTOK" $M wrap --to "$AA" --shares 1001
must "vuelve a envolver 400 para A" "$WTOK" $M wrap --to "$AA" --shares 400
must "abrir canjes" "$WTOK" $M set_redemptions_open --open true
must "A canjea 400" "$WTOK" $A unwrap --from "$AA" --shares 400
bal "$ASSET" "$AA"; check "A recibio el activo original" "$RES" 2000
must "ingreso del activo: 30" "$ASSET" $M transfer --from "$MA" --to "$WTOK" --amount 30
must "barrer el excedente" "$WTOK" $M sweep --token "$ASSET"; check "solo el excedente" "$RES" 30
must "pago a la pool envuelta" "$USD" $M transfer --from "$MA" --to "$WPOOL" --amount 10000
must "abrir ronda" "$WPOOL" $M create_distribution --token_address "$USD"
must "A cobra de la pool envuelta" "$WPOOL" $A claim --shareholder "$AA" --round_id 0

echo; echo "PASS $PASS  FAIL $FAIL"; [ $FAIL -eq 0 ]
