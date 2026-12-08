#!/usr/bin/env bash
# Multilingual ErnosPlain Parity Gate
# Verifies all 10 major world languages (en, es, zh, hi, pt, fr, ar, de, ja, ru)
# across BOTH the Rust compiler (`ernos`) and the self-hosted compiler (`epc`).

set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

ERNOS="./target/release/ernos"
EPC="./epc"

if [ ! -x "$ERNOS" ]; then
    echo "ERROR: $ERNOS not found — build with cargo build --release first."
    exit 1
fi
if [ ! -x "$EPC" ]; then
    echo "ERROR: $EPC not found — build self-hosted epc first."
    exit 1
fi

TMPDIR_GATE="$(mktemp -d /tmp/ernos_multilingual_gate.XXXXXX)"
trap 'rm -rf "$TMPDIR_GATE"' EXIT

PASS=0
FAIL=0

pass() {
    echo "  ✓ $1"
    PASS=$((PASS + 1))
}

fail() {
    echo "  ✗ $1"
    FAIL=$((FAIL + 1))
}

echo "================================================================"
echo " ErnosPlain Multilingual Parity Gate (10 Languages, ernos + epc)"
echo "================================================================"
echo ""

# ── Tier 1: Native Unicode programs in all 9 non-English languages ──
echo "[Tier 1] Native Unicode programs (examples/multilingual/*.ep) — ernos vs epc"
for f in examples/multilingual/*.ep; do
    base="$(basename "$f" .ep)"
    cp "$f" "$TMPDIR_GATE/${base}.ep"

    if ! "$ERNOS" "$TMPDIR_GATE/${base}.ep" >/dev/null 2>"$TMPDIR_GATE/${base}_ernos.err"; then
        cat "$TMPDIR_GATE/${base}_ernos.err"
        fail "Tier 1 ernos compile failed: $base"
        continue
    fi
    "$TMPDIR_GATE/${base}" > "$TMPDIR_GATE/${base}_ernos.out"
    rm -f "$TMPDIR_GATE/${base}" "$TMPDIR_GATE/${base}_compiled.c"

    if ! "$EPC" "$TMPDIR_GATE/${base}.ep" >/dev/null 2>"$TMPDIR_GATE/${base}_epc.err"; then
        cat "$TMPDIR_GATE/${base}_epc.err"
        fail "Tier 1 epc compile failed: $base"
        continue
    fi
    "$TMPDIR_GATE/${base}" > "$TMPDIR_GATE/${base}_epc.out"
    rm -f "$TMPDIR_GATE/${base}" "$TMPDIR_GATE/${base}_compiled.c"

    if diff -u "$TMPDIR_GATE/${base}_ernos.out" "$TMPDIR_GATE/${base}_epc.out" >/dev/null; then
        pass "Native Unicode parity (ernos == epc): $base"
    else
        diff -u "$TMPDIR_GATE/${base}_ernos.out" "$TMPDIR_GATE/${base}_epc.out"
        fail "Tier 1 stdout mismatch: $base"
    fi
done

# Tier 1b: CLI --lang override without header (Spanish file stripped of line 1)
tail -n +2 examples/multilingual/es_tienda.ep > "$TMPDIR_GATE/es_nohdr.ep"
"$ERNOS" "$TMPDIR_GATE/es_nohdr.ep" --lang es >/dev/null
"$TMPDIR_GATE/es_nohdr" > "$TMPDIR_GATE/es_nohdr_ernos.out"
rm -f "$TMPDIR_GATE/es_nohdr" "$TMPDIR_GATE/es_nohdr_compiled.c"
"$EPC" "$TMPDIR_GATE/es_nohdr.ep" --lang es >/dev/null
"$TMPDIR_GATE/es_nohdr" > "$TMPDIR_GATE/es_nohdr_epc.out"
rm -f "$TMPDIR_GATE/es_nohdr" "$TMPDIR_GATE/es_nohdr_compiled.c"
if diff -u "$TMPDIR_GATE/es_tienda_ernos.out" "$TMPDIR_GATE/es_nohdr_ernos.out" >/dev/null \
   && diff -u "$TMPDIR_GATE/es_tienda_ernos.out" "$TMPDIR_GATE/es_nohdr_epc.out" >/dev/null; then
    pass "CLI --lang es override without header (ernos == epc)"
else
    fail "CLI --lang es override mismatch"
fi

# Tier 1c: ASan memory safety check on representative Unicode programs (zh + ar)
for base in zh_shop ar_matjar; do
    if "$ERNOS" "$TMPDIR_GATE/${base}.ep" --asan >/dev/null 2>&1 \
       && "$TMPDIR_GATE/${base}" > "$TMPDIR_GATE/${base}_asan.out" \
       && diff -u "$TMPDIR_GATE/${base}_ernos.out" "$TMPDIR_GATE/${base}_asan.out" >/dev/null; then
        pass "ASan clean on Unicode native program: $base"
    else
        fail "ASan failed on Unicode native program: $base"
    fi
    rm -f "$TMPDIR_GATE/${base}" "$TMPDIR_GATE/${base}_compiled.c"
done

echo ""
# ── Tier 2: Full 10-language flagship bakery.ep translation + parity ──
echo "[Tier 2] Flagship examples/bakery.ep translated into all 10 languages (verify + ernos + epc)"
cp examples/bakery.ep "$TMPDIR_GATE/bakery_orig.ep"
"$ERNOS" "$TMPDIR_GATE/bakery_orig.ep" >/dev/null
"$TMPDIR_GATE/bakery_orig" > "$TMPDIR_GATE/bakery_expected.out"
rm -f "$TMPDIR_GATE/bakery_orig" "$TMPDIR_GATE/bakery_orig_compiled.c"

for lang in en es zh hi pt fr ar de ja ru; do
    out_ep="$TMPDIR_GATE/bakery_${lang}.ep"
    if ! "$ERNOS" to-prose examples/bakery.ep --lang "$lang" --output "$out_ep" --verify >/dev/null 2>"$TMPDIR_GATE/bakery_${lang}_conv.err"; then
        cat "$TMPDIR_GATE/bakery_${lang}_conv.err"
        fail "Tier 2 to-prose --verify failed: $lang"
        continue
    fi

    "$ERNOS" "$out_ep" >/dev/null
    "$TMPDIR_GATE/bakery_${lang}" > "$TMPDIR_GATE/bakery_${lang}_ernos.out"
    rm -f "$TMPDIR_GATE/bakery_${lang}" "$TMPDIR_GATE/bakery_${lang}_compiled.c"

    "$EPC" "$out_ep" >/dev/null
    "$TMPDIR_GATE/bakery_${lang}" > "$TMPDIR_GATE/bakery_${lang}_epc.out"
    rm -f "$TMPDIR_GATE/bakery_${lang}" "$TMPDIR_GATE/bakery_${lang}_compiled.c"

    if diff -u "$TMPDIR_GATE/bakery_expected.out" "$TMPDIR_GATE/bakery_${lang}_ernos.out" >/dev/null \
       && diff -u "$TMPDIR_GATE/bakery_expected.out" "$TMPDIR_GATE/bakery_${lang}_epc.out" >/dev/null; then
        pass "bakery.ep → $lang (AST verified + ernos == epc == English)"
    else
        fail "Tier 2 runtime mismatch for bakery.ep → $lang"
    fi
done

echo ""
# ── Tier 3: Cross-language module imports (ES importing ZH + RU + EN) ──
echo "[Tier 3] Cross-language module imports (Spanish main importing Chinese, Russian, and English modules)"
mkdir -p "$TMPDIR_GATE/xlang"

cat > "$TMPDIR_GATE/xlang/zh_math.ep" << 'EOF'
定义 计算折扣 带 原价 (整数) 和 折扣 (整数) 返回 整数。
返回 原价 - (原价 * 折扣) / １００。
结束。
EOF

cat > "$TMPDIR_GATE/xlang/ru_helper.ep" << 'EOF'
Определить удвоить с значение (Число) возвращая Число.
Вернуть значение * 2.
Конец.
EOF

cat > "$TMPDIR_GATE/xlang/en_format.ep" << 'EOF'
To tag_total with amount (Number) returning Text.
Give back f"[TOTAL={amount}]".
Done.
EOF

cat > "$TMPDIR_GATE/xlang/es_main.ep" << 'EOF'
Idioma: español.

Usar "zh_math".
Usar "ru_helper".
Usar "en_format".

Para empezar.
Sea rebajado igual a 计算折扣(500, 20).
Sea doblado igual a удвоить(rebajado).
Decir tag_total(doblado).
Devolver 0.
Fin.
EOF

"$ERNOS" "$TMPDIR_GATE/xlang/es_main.ep" >/dev/null
"$TMPDIR_GATE/xlang/es_main" > "$TMPDIR_GATE/xlang_ernos.out"
rm -f "$TMPDIR_GATE/xlang/es_main" "$TMPDIR_GATE/xlang/es_main_compiled.c"

"$EPC" "$TMPDIR_GATE/xlang/es_main.ep" >/dev/null
"$TMPDIR_GATE/xlang/es_main" > "$TMPDIR_GATE/xlang_epc.out"
rm -f "$TMPDIR_GATE/xlang/es_main" "$TMPDIR_GATE/xlang/es_main_compiled.c"

if [ "$(cat "$TMPDIR_GATE/xlang_ernos.out")" = "[TOTAL=800]" ] \
   && diff -u "$TMPDIR_GATE/xlang_ernos.out" "$TMPDIR_GATE/xlang_epc.out" >/dev/null; then
    pass "Cross-language import ES → (ZH + RU + EN) == [TOTAL=800] (ernos == epc)"
else
    fail "Cross-language import output mismatch (ernos='$(cat "$TMPDIR_GATE/xlang_ernos.out")', epc='$(cat "$TMPDIR_GATE/xlang_epc.out")')"
fi

echo ""
# ── Tier 4: 10-hop lossless round-trip chain ──
echo "[Tier 4] 10-hop lossless round-trip chain (en → es → zh → hi → pt → fr → ar → de → ja → ru → en)"
prev="examples/bakery.ep"
chain_ok=1
for lang in es zh hi pt fr ar de ja ru en; do
    nxt="$TMPDIR_GATE/chain_${lang}.ep"
    if ! "$ERNOS" to-prose "$prev" --lang "$lang" --output "$nxt" --verify >/dev/null 2>&1; then
        fail "Tier 4 chain broke at hop → $lang"
        chain_ok=0
        break
    fi
    prev="$nxt"
done
if [ "$chain_ok" -eq 1 ]; then
    "$ERNOS" "$TMPDIR_GATE/chain_en.ep" >/dev/null
    "$TMPDIR_GATE/chain_en" > "$TMPDIR_GATE/chain_ernos.out"
    rm -f "$TMPDIR_GATE/chain_en" "$TMPDIR_GATE/chain_en_compiled.c"
    "$EPC" "$TMPDIR_GATE/chain_en.ep" >/dev/null
    "$TMPDIR_GATE/chain_en" > "$TMPDIR_GATE/chain_epc.out"
    rm -f "$TMPDIR_GATE/chain_en" "$TMPDIR_GATE/chain_en_compiled.c"
    if diff -u "$TMPDIR_GATE/bakery_expected.out" "$TMPDIR_GATE/chain_ernos.out" >/dev/null \
       && diff -u "$TMPDIR_GATE/bakery_expected.out" "$TMPDIR_GATE/chain_epc.out" >/dev/null; then
        pass "10-hop chain lossless (AST verified every hop + ernos == epc == original)"
    else
        fail "Tier 4 final chain binary output mismatch"
    fi
fi

echo ""
# ── Tier 5: --list-languages CLI parity ──
echo "[Tier 5] --list-languages CLI flag parity"
ernos_langs="$("$ERNOS" --list-languages)"
epc_langs="$("$EPC" --list-languages)"
list_ok=1
for code in en es zh hi pt fr ar de ja ru; do
    if ! echo "$ernos_langs" | grep -q "  ${code} "; then
        fail "ernos --list-languages missing $code"
        list_ok=0
    fi
    if ! echo "$epc_langs" | grep -q "  ${code} "; then
        fail "epc --list-languages missing $code"
        list_ok=0
    fi
done
if [ "$list_ok" -eq 1 ]; then
    pass "Both ernos and epc --list-languages list all 10 languages"
fi

echo ""
echo "================================================================"
echo " Multilingual Parity Gate Summary: $PASS passed, $FAIL failed"
echo "================================================================"
[ "$FAIL" -eq 0 ]
