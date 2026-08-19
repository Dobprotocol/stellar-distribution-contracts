#!/usr/bin/env bash
#
# End-to-end del collateral_vault en Stellar TESTNET, contra un splitter_v2 de
# verdad en vez del splitter de mentira que usa `cargo test`.
#
#   bash scripts/e2e_testnet_collateral.sh
#
# Requiere: stellar CLI con la red `testnet` configurada y las identidades
# deployer / sh1 / sh2 financiadas por friendbot. No toca mainnet.
#
# Por que tarda ~8 minutos: las cuotas impagas se cuentan contra el reloj de la
# cadena y una cadena real no se puede warpear. El schedule se arma con
# intervalos de 60s y el script espera de verdad a que venzan. Los caminos que
# necesitan dias (la mora de 7 dias del retiro, el vencimiento de rondas) se
# quedan en cargo test, donde el timestamp si se manipula.
#
# Nota de bash, la misma que en e2e_testnet_v2.sh: nada de `pipefail` ni de
# `cmd | grep -q`. grep -q sale al primer match, el CLI muere con SIGPIPE y el
# pipeline devuelve 141 justo cuando la asercion se cumplio.
set -u

NET=testnet
SRC=deployer
ADMIN=$(stellar keys address deployer)
SH1=$(stellar keys address sh1)
SH2=$(stellar keys address sh2)

PASS=0
FAIL=0
OUT=""
RES=""
ok()  { echo "  ✅ $1"; PASS=$((PASS + 1)); }
bad() { echo "  ❌ $1"; FAIL=$((FAIL + 1)); }
check() { if [ "$2" = "$3" ]; then ok "$1 ($2)"; else bad "$1: esperaba '$3', obtuve '$2'"; fi; }
tail3() { printf '%s' "$OUT" | tail -3 | tr '\n' ' '; }

# El CLI serializa los structs en JSON compacto ("k":v). Comparar contra el
# texto crudo obliga a acertar el espaciado del CLI, que no es contrato de nada.
jhas() { [[ "$(printf '%s' "$OUT" | tr -d ' ')" == *"$1"* ]]; }

run() {
    OUT=$(stellar contract invoke --id "$1" --source "$2" --network $NET -- "${@:3}" 2>&1)
    local st=$?
    RES=$(printf '%s' "$OUT" | tail -1)
    return $st
}

transient() { [[ "$OUT" == *"Request timeout"* || "$OUT" == *"error sending request"* || "$OUT" == *"Connection"* || "$OUT" == *"503"* ]]; }

must() {
    local label=$1; shift
    local i
    for i in 1 2 3; do
        if run "$@"; then ok "$label"; return; fi
        transient || break
        echo "  ...RPC intermitente en '$label', reintento $i"
        sleep 5
    done
    bad "$label — $(tail3)"
}

# Igual que must, pero sin contar un PASS: para pasos de plomeria cuyo exito ya
# se comprueba mas adelante con una asercion de verdad.
step() {
    local i
    for i in 1 2 3; do
        run "$@" && return 0
        transient || break
        sleep 5
    done
    echo "  ⚠️  paso fallido: $(tail3)"
    return 1
}

expect_err() {
    local label=$1 code=$2; shift 2
    local i st=0
    for i in 1 2 3; do
        run "$@"; st=$?
        [ $st -eq 0 ] && break
        transient || break
        echo "  ...RPC intermitente en '$label', reintento $i"
        sleep 5
    done
    if [ $st -eq 0 ]; then
        bad "$label: paso sin error (esperaba #$code)"
    elif [[ "$OUT" == *"Error(Contract, #$code)"* ]]; then
        ok "$label -> Error #$code"
    else
        bad "$label: esperaba #$code — $(tail3)"
    fi
}

# Espera a que el reloj de pared pase el instante dado, con margen para que el
# ledger lo alcance.
wait_until() {
    local target=$((${1} + 20))
    local now
    now=$(date +%s)
    if [ "$now" -lt "$target" ]; then
        echo "  ⏳ esperando $((target - now))s hasta $2..."
        sleep $((target - now))
    fi
}

INT=60   # intervalo entre cuotas, en segundos

echo "admin: $ADMIN"

# ---------------------------------------------------------------- 1. upload
echo
echo "[1] subiendo wasms a testnet..."
W=target/wasm32v1-none/release
up() { stellar contract upload --wasm "$1" --source $SRC --network $NET 2>/dev/null | tail -1; }
HASH_VAULT=$(up $W/collateral_vault.wasm)
HASH_SPLITTER=$(up $W/soro_splitter_v2.wasm)
HASH_PT=$(up $W/participation_token.wasm)
echo "  collateral_vault:    $HASH_VAULT"
echo "  soro_splitter_v2:    $HASH_SPLITTER"
echo "  participation_token: $HASH_PT"

# ------------------------------------------------------ 2. token colateral
# Una instancia de participation_token hace de token aceptado: implementa
# SEP-41 completo y evita el baile de trustlines de un activo clasico.
echo
echo "[2] token de colateral (TCOL) + splitter con dos accionistas..."
TCOL=$(stellar contract deploy --wasm-hash "$HASH_PT" --source $SRC --network $NET 2>/dev/null | tail -1)
step "$TCOL" $SRC initialize --admin "$ADMIN" --decimal 0 --name TCOL --symbol TCOL
step "$TCOL" $SRC mint --to "$ADMIN" --amount 1000000

SPLITTER=$(stellar contract deploy --wasm-hash "$HASH_SPLITTER" --source $SRC --network $NET 2>/dev/null | tail -1)
PT=$(stellar contract deploy --wasm-hash "$HASH_PT" --source $SRC --network $NET 2>/dev/null | tail -1)
step "$PT" $SRC initialize --admin "$SPLITTER" --decimal 0 --name POOL --symbol POOL
step "$SPLITTER" $SRC init \
    --admin "$ADMIN" \
    --shares "[{\"shareholder\":\"$SH1\",\"share\":\"7000\"},{\"shareholder\":\"$SH2\",\"share\":\"3000\"}]" \
    --mutable true \
    --participation_token "$PT"
# El gate de 12h entre distribuciones bloquearia la segunda liquidacion; se
# apaga, dejando la ventana de reclamo en el piso legal de 30 dias.
step "$SPLITTER" $SRC set_distribution_config \
    --config '{"min_interval_seconds":0,"claim_delay_seconds":0,"round_expiry_seconds":2592000,"last_distribution_time":0}'
echo "  TCOL:     $TCOL"
echo "  splitter: $SPLITTER"

# --------------------------------------------------------------- 3. vault
echo
echo "[3] desplegando el vault..."
VAULT=$(stellar contract deploy --wasm-hash "$HASH_VAULT" --source $SRC --network $NET 2>/dev/null | tail -1)
must "initialize" "$VAULT" $SRC initialize --admin "$ADMIN"
expect_err "initialize dos veces" 2 "$VAULT" $SRC initialize --admin "$ADMIN"
echo "  vault: $VAULT"

# ------------------------------------------------- 4. guardas del deposito
echo
echo "[4] guardas del deposito"
expect_err "token fuera de la lista" 5 "$VAULT" $SRC deposit_collateral \
    --pool "$SPLITTER" --depositor "$ADMIN" --token "$TCOL" --amount 90000 --miss_threshold 1 --events_total 3
must "el admin habilita TCOL" "$VAULT" $SRC set_token_allowed --token "$TCOL" --allowed true
run "$VAULT" $SRC is_token_allowed --token "$TCOL"
check "TCOL queda en la lista" "$RES" "true"

# Sin schedule on-chain no hay cuota vencida que senalar.
expect_err "pool sin schedule on-chain" 11 "$VAULT" $SRC deposit_collateral \
    --pool "$SPLITTER" --depositor "$ADMIN" --token "$TCOL" --amount 90000 --miss_threshold 1 --events_total 3

expect_err "eventos = 4" 7 "$VAULT" $SRC deposit_collateral \
    --pool "$SPLITTER" --depositor "$ADMIN" --token "$TCOL" --amount 90000 --miss_threshold 1 --events_total 4
expect_err "umbral = 0" 8 "$VAULT" $SRC deposit_collateral \
    --pool "$SPLITTER" --depositor "$ADMIN" --token "$TCOL" --amount 90000 --miss_threshold 0 --events_total 3
expect_err "monto = 0" 6 "$VAULT" $SRC deposit_collateral \
    --pool "$SPLITTER" --depositor "$ADMIN" --token "$TCOL" --amount 0 --miss_threshold 1 --events_total 3

# ------------------------------------------------------------ 5. deposito
echo
echo "[5] schedule on-chain + deposito de colateral"
BASE=$(( $(date +%s) + 120 ))
slot() { echo $(( BASE + INT * ($1 - 1) )); }
must "set_schedule (12 cuotas de ${INT}s)" "$SPLITTER" $SRC set_schedule \
    --first_distribution_time "$BASE" --interval_seconds $INT --total_distributions 12

must "deposit_collateral 90000 (umbral 1, 3 eventos)" "$VAULT" $SRC deposit_collateral \
    --pool "$SPLITTER" --depositor "$ADMIN" --token "$TCOL" --amount 90000 --miss_threshold 1 --events_total 3

run "$TCOL" $SRC balance --id "$VAULT"
check "el vault custodia el colateral" "$RES" '"90000"'

# El pool de snapshot se arma ahora, con el mismo calendario, para que cuando le
# toque el turno ya arrastre cuotas impagas y no haya que esperarlas de nuevo.
SPLITTER_S=$(stellar contract deploy --wasm-hash "$HASH_SPLITTER" --source $SRC --network $NET 2>/dev/null | tail -1)
PT_S=$(stellar contract deploy --wasm-hash "$HASH_PT" --source $SRC --network $NET 2>/dev/null | tail -1)
step "$PT_S" $SRC initialize --admin "$SPLITTER_S" --decimal 0 --name POOLS --symbol POOLS
step "$SPLITTER_S" $SRC init \
    --admin "$ADMIN" \
    --shares "[{\"shareholder\":\"$SH1\",\"share\":\"10000\"}]" \
    --mutable true \
    --participation_token "$PT_S"
step "$SPLITTER_S" $SRC set_require_snapshot --value true
step "$SPLITTER_S" $SRC set_schedule \
    --first_distribution_time "$BASE" --interval_seconds $INT --total_distributions 12
must "colateral sobre un pool de snapshot" "$VAULT" $SRC deposit_collateral \
    --pool "$SPLITTER_S" --depositor "$ADMIN" --token "$TCOL" --amount 30000 --miss_threshold 1 --events_total 3

run "$VAULT" $SRC get_position --pool "$SPLITTER"
if jhas '"remaining":"90000"' && jhas '"slots_due_at_deposit":0' && jhas "\"interval_seconds\":$INT"; then
    ok "la posicion congelo los terminos del schedule"
else
    bad "posicion inesperada: $(tail3)"
fi

expect_err "una posicion por pool" 9 "$VAULT" $SRC deposit_collateral \
    --pool "$SPLITTER" --depositor "$ADMIN" --token "$TCOL" --amount 1000 --miss_threshold 1 --events_total 3

run "$VAULT" $SRC get_missed --pool "$SPLITTER"
check "al dia al depositar" "$RES" "0"
expect_err "no se liquida un pool al dia" 13 "$VAULT" $SRC liquidate --pool "$SPLITTER"

# ------------------------------------------------- 6. primera liquidacion
echo
echo "[6] primera cuota impaga -> primer tercio"
wait_until "$(slot 1)" "la cuota 1"
run "$VAULT" $SRC get_missed --pool "$SPLITTER"
check "una cuota impaga" "$RES" "1"
run "$VAULT" $SRC is_liquidatable --pool "$SPLITTER"
check "el primer tercio esta desbloqueado" "$RES" "true"
run "$VAULT" $SRC get_next_slice --pool "$SPLITTER"
check "el tercio son 30000" "$RES" '"30000"'

# Cualquiera puede liquidar: la firma la pone sh1, que no es ni el admin del
# vault ni el del pool.
must "sh1 (un tercero) liquida" "$VAULT" sh1 liquidate --pool "$SPLITTER"
run "$VAULT" $SRC get_position --pool "$SPLITTER"
if jhas '"seized":"30000"' && jhas '"remaining":"60000"'; then
    ok "30000 incautados, 60000 siguen respaldando"
else
    bad "posicion tras liquidar: $(tail3)"
fi
expect_err "no se liquida dos veces con una sola impaga" 13 "$VAULT" $SRC liquidate --pool "$SPLITTER"

echo
echo "[7] el colateral incautado se paga como la distribucion que faltó"
must "sh1 empuja al pool" "$VAULT" sh1 push_to_pool --pool "$SPLITTER"
# El splitter descuenta su comision de distribucion (0.5%) sobre todo lo que
# reparte, colateral liquidado incluido: 30000 - 150.
run "$TCOL" $SRC balance --id "$SPLITTER"
check "el pool recibio el tercio menos la comision" "$RES" '"29850"'
run "$VAULT" $SRC get_missed --pool "$SPLITTER"
check "la cuota quedo cubierta" "$RES" "0"
expect_err "no queda nada que empujar" 16 "$VAULT" $SRC push_to_pool --pool "$SPLITTER"

# El accionista cobra su parte de la ronda como cualquier otra.
run "$SPLITTER" $SRC get_claimable --shareholder "$SH1" --round_id 0; CLAIMABLE=$RES
run "$TCOL" $SRC balance --id "$SH1"; BEFORE=${RES//\"/}
must "sh1 reclama su 70%" "$SPLITTER" sh1 claim --shareholder "$SH1" --round_id 0
run "$TCOL" $SRC balance --id "$SH1"; AFTER=${RES//\"/}
check "cobro lo que decia get_claimable" "\"$((AFTER - BEFORE))\"" "$CLAIMABLE"

# ------------------------------------------------- 8. escalonado de verdad
echo
echo "[8] escalonado: el segundo tercio pide dos impagas, no una"
wait_until "$(slot 2)" "la cuota 2"
run "$VAULT" $SRC get_missed --pool "$SPLITTER"
check "una impaga otra vez" "$RES" "1"
expect_err "el segundo tercio sigue bloqueado" 13 "$VAULT" $SRC liquidate --pool "$SPLITTER"
run "$VAULT" $SRC get_misses_until_next --pool "$SPLITTER"
check "falta una impaga mas" "$RES" "1"

wait_until "$(slot 3)" "la cuota 3"
run "$VAULT" $SRC get_missed --pool "$SPLITTER"
check "dos impagas" "$RES" "2"
must "segundo tercio" "$VAULT" sh1 liquidate --pool "$SPLITTER"
must "empujar al pool" "$VAULT" sh1 push_to_pool --pool "$SPLITTER"
run "$TCOL" $SRC balance --id "$SPLITTER"
BAL2=${RES//\"/}
if [ "$BAL2" -gt 30000 ]; then ok "el pool recibio el segundo tercio ($BAL2 acumulado)"; else bad "el pool no recibio el segundo tercio: $BAL2"; fi

# --------------------------------------------- 9. el operador apaga el reloj
# El admin del pool es el moroso. Si el vault leyera el schedule en vivo, esta
# sola llamada borraria todas las cuotas impagas.
echo
echo "[9] el operador apaga el schedule y las impagas siguen corriendo"
must "disable_schedule (lo llama el admin del pool)" "$SPLITTER" $SRC disable_schedule
run "$SPLITTER" $SRC get_schedule
if jhas '"enabled":false'; then ok "el schedule quedo apagado on-chain"; else bad "no se apago: $(tail3)"; fi

# Una distribucion tapa todas las cuotas vencidas hasta su fecha, asi que tras el
# empujon de la cuota 3 la mora vuelve a cero y el tercer tercio (3 impagas) abre
# recien en la cuota 6.
wait_until "$(slot 6)" "la cuota 6"
run "$VAULT" $SRC get_missed --pool "$SPLITTER"
MISSED=${RES//\"/}
if [ "$MISSED" -ge 3 ]; then ok "el vault sigue contando ($MISSED impagas) pese al schedule apagado"; else bad "el apagado borro la mora: $MISSED"; fi

must "tercer tercio, con el schedule apagado" "$VAULT" sh1 liquidate --pool "$SPLITTER"
run "$VAULT" $SRC get_position --pool "$SPLITTER"
if jhas '"remaining":"0"' && jhas '"events_executed":3'; then
    ok "colateral agotado en tres eventos"
else
    bad "posicion tras el tercer evento: $(tail3)"
fi
expect_err "no hay cuarto evento" 15 "$VAULT" $SRC liquidate --pool "$SPLITTER"

# Con el schedule apagado, trigger_scheduled_distribution rebota — y el vault
# se queda la plata en vez de dejarla varada en un pool que no la distribuye.
run "$VAULT" $SRC push_to_pool --pool "$SPLITTER"
if [ $? -ne 0 ]; then ok "push_to_pool rebota contra un schedule apagado"; else bad "push_to_pool paso con el schedule apagado"; fi
run "$TCOL" $SRC balance --id "$SPLITTER"
BAL3=${RES//\"/}
if [ "$BAL3" -eq "$BAL2" ]; then
    ok "lo incautado sigue en el vault, no varado en el pool ($BAL2 en el pool)"
else
    bad "el push fallido movio plata al pool: $BAL2 -> $BAL3"
fi
run "$VAULT" $SRC get_position --pool "$SPLITTER"
if jhas '"seized":"30000"'; then ok "el tercer tercio sigue anotado como incautado"; else bad "posicion: $(tail3)"; fi

echo
echo "[10] la puerta firmada por el admin necesita firmar la auth entry"
# push_to_pool_admin llama a create_distribution, que hace admin.require_auth()
# un nivel por debajo del vault. La firma de la cuenta origen solo autoriza la
# invocacion raiz, asi que esa autorizacion anidada exige una
# SorobanAuthorizationEntry firmada aparte — algo que el CLI no arma y que el
# backend/Freighter si hacen (authorizeEntry). Aqui se afirma la limitacion en
# vez de fingir que la ruta quedo probada: se verifica cuando la construya el
# backend con el SDK.
run "$VAULT" $SRC push_to_pool_admin --pool "$SPLITTER"
if [ $? -ne 0 ] && [[ "$OUT" == *"Auth, InvalidAction"* ]]; then
    ok "el CLI no puede firmar la auth entry anidada (limitacion conocida)"
else
    bad "push_to_pool_admin se comporto distinto de lo documentado — $(tail3)"
fi
run "$TCOL" $SRC balance --id "$SPLITTER"
if [ "${RES//\"/}" -eq "$BAL2" ]; then ok "el intento fallido no movio nada"; else bad "movio plata al pool: $(tail3)"; fi
run "$VAULT" $SRC get_position --pool "$SPLITTER"
if jhas '"seized":"30000"'; then ok "lo incautado sigue anotado"; else bad "posicion alterada: $(tail3)"; fi

# ----------------------------------------- 11. el pool que la plataforma crea
# El wizard enciende require_snapshot en todo pool V2 nuevo, y ahi
# trigger_scheduled_distribution esta apagado por diseno (auditoria S-1). El
# colateral tiene que servir igual: se incauta sin permiso y se entrega sin
# permiso; lo unico que necesita firma es abrir la ronda, porque la raiz Merkle
# se calcula fuera de la cadena y ningun contrato puede inventarla.
echo
echo "[11] pool de snapshot: el colateral llega igual, la ronda necesita la raiz"
run "$VAULT" $SRC get_missed --pool "$SPLITTER_S"
MISS_S=${RES//\"/}
if [ "$MISS_S" -ge 1 ]; then
    ok "el vault mide la mora de un pool de snapshot ($MISS_S impagas)"
else
    bad "el pool de snapshot no acumulo mora: $MISS_S"
fi

must "sh2 (un tercero) incauta el primer tercio" "$VAULT" sh2 liquidate --pool "$SPLITTER_S"
must "push_to_pool entrega el colateral" "$VAULT" sh2 push_to_pool --pool "$SPLITTER_S"
run "$TCOL" $SRC balance --id "$SPLITTER_S"
check "el pool de snapshot recibio el tercio entero (sin comision, aun no hay ronda)" "$RES" '"10000"'
run "$VAULT" $SRC get_position --pool "$SPLITTER_S"
if jhas '"seized":"0"'; then ok "el vault no se quedo con nada"; else bad "posicion: $(tail3)"; fi

# Entregar no es distribuir: mientras nadie abra la ronda la cuota sigue impaga,
# y por eso el siguiente tercio queda disponible enseguida. La plata no se
# pierde — sale del splitter por una distribucion o no sale.
run "$VAULT" $SRC get_missed --pool "$SPLITTER_S"
if [ "${RES//\"/}" -ge 2 ]; then
    ok "entregar sin ronda no borra la cuota impaga"
else
    bad "la entrega sin ronda borro la mora: $(tail3)"
fi
must "segundo tercio del pool de snapshot" "$VAULT" sh2 liquidate --pool "$SPLITTER_S"

# push_to_pool_snapshot llama a create_distribution_snapshot, que exige el admin
# del pool una capa mas abajo: misma auth entry anidada que el CLI no firma.
run "$VAULT" $SRC push_to_pool_snapshot --pool "$SPLITTER_S" \
    --merkle_root 0707070707070707070707070707070707070707070707070707070707070707
if [ $? -ne 0 ] && [[ "$OUT" == *"Auth, InvalidAction"* ]]; then
    ok "la ronda con raiz la firma el admin (limitacion conocida del CLI)"
else
    bad "push_to_pool_snapshot se comporto distinto de lo documentado — $(tail3)"
fi
run "$VAULT" $SRC get_position --pool "$SPLITTER_S"
if jhas '"seized":"10000"'; then ok "el segundo tercio sigue anotado en el vault"; else bad "posicion: $(tail3)"; fi

# ------------------------------------------------------- 12. salida del pool B
# Un pool al dia, con las cuotas lejos, para ejercitar el aviso de retiro.
echo
echo "[12] retiro: pool al dia, con aviso previo"
SPLITTER_B=$(stellar contract deploy --wasm-hash "$HASH_SPLITTER" --source $SRC --network $NET 2>/dev/null | tail -1)
PT_B=$(stellar contract deploy --wasm-hash "$HASH_PT" --source $SRC --network $NET 2>/dev/null | tail -1)
step "$PT_B" $SRC initialize --admin "$SPLITTER_B" --decimal 0 --name POOLB --symbol POOLB
step "$SPLITTER_B" $SRC init \
    --admin "$ADMIN" \
    --shares "[{\"shareholder\":\"$SH1\",\"share\":\"10000\"}]" \
    --mutable true \
    --participation_token "$PT_B"
step "$SPLITTER_B" $SRC set_schedule \
    --first_distribution_time $(( $(date +%s) + 86400 )) --interval_seconds 86400 --total_distributions 12
must "colateral en el pool B" "$VAULT" $SRC deposit_collateral \
    --pool "$SPLITTER_B" --depositor "$ADMIN" --token "$TCOL" --amount 30000 --miss_threshold 3 --events_total 3

expect_err "no hay salida sin aviso" 17 "$VAULT" $SRC withdraw_collateral --pool "$SPLITTER_B"
must "anunciar el retiro" "$VAULT" $SRC announce_withdraw --pool "$SPLITTER_B"
expect_err "la mora de 7 dias corre" 18 "$VAULT" $SRC withdraw_collateral --pool "$SPLITTER_B"
must "cancelar el retiro" "$VAULT" $SRC cancel_withdraw --pool "$SPLITTER_B"
expect_err "cancelado deja de contar" 17 "$VAULT" $SRC withdraw_collateral --pool "$SPLITTER_B"

# En el pool A ya no queda nada retirable, y ademas esta en mora.
expect_err "el pool A no tiene nada que retirar" 20 "$VAULT" $SRC announce_withdraw --pool "$SPLITTER"

# ----------------------------------------------------------------- resumen
echo
echo "=============================================="
echo " vault:      $VAULT"
echo " wasm hash:  $HASH_VAULT"
echo " splitter A: $SPLITTER"
echo " splitter B: $SPLITTER_B"
echo " splitter S: $SPLITTER_S   (require_snapshot)"
echo " TCOL:       $TCOL"
echo "----------------------------------------------"
echo " PASS: $PASS   FAIL: $FAIL"
echo "=============================================="
[ "$FAIL" -eq 0 ]
