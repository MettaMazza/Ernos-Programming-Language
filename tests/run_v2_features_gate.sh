#!/usr/bin/env bash
# ErnosPlain v2 Hardening Gate — Pillars 1, 2, and 3 Parity Verification
# Verifies every feature across BOTH `ernos` (Rust) and self-hosted `epc` (Ernos).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
ERNOS="${ERNOS:-$ROOT/target/release/ernos}"
EPC="${EPC:-$ROOT/epc}"

WORK="$(mktemp -d "${TMPDIR:-/tmp}/ep_v2_gate.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

PASS=0
FAIL=0

pass_case() {
    PASS=$((PASS + 1))
    printf "  \033[32mPASS\033[0m %s\n" "$1"
}

fail_case() {
    FAIL=$((FAIL + 1))
    printf "  \033[31mFAIL\033[0m %s — %s\n" "$1" "$2"
}

compile_and_diff() {
    local name="$1"
    local src_file="$2"
    local expected="$3"
    local stem="${src_file%.ep}"
    local rs_out="$WORK/${name}_rs.out"
    local ep_out="$WORK/${name}_ep.out"

    if ! "$ERNOS" "$src_file" >/dev/null 2>&1; then
        fail_case "$name" "ernos compile failed"
        return
    fi
    "$stem" > "$rs_out"
    rm -f "$stem" "${stem}_compiled.c"

    if ! "$EPC" "$src_file" >/dev/null 2>&1; then
        fail_case "$name" "epc compile failed"
        return
    fi
    "$stem" > "$ep_out"
    rm -f "$stem" "${stem}_compiled.c"

    if ! diff -u "$rs_out" "$ep_out" >/dev/null; then
        fail_case "$name" "ernos vs epc output mismatch"
        return
    fi
    if [ -n "$expected" ]; then
        printf "%s\n" "$expected" > "$WORK/${name}_exp.out"
        if ! diff -u "$WORK/${name}_exp.out" "$rs_out" >/dev/null; then
            fail_case "$name" "output did not match expected"
            diff -u "$WORK/${name}_exp.out" "$rs_out" | head -n 12
            return
        fi
    fi
    pass_case "$name"
}

expect_both_reject() {
    local name="$1"
    local src_file="$2"
    local rs_ok=0
    local ep_ok=0
    "$ERNOS" "$src_file" >/dev/null 2>&1 && rs_ok=1 || true
    "$EPC" "$src_file" >/dev/null 2>&1 && ep_ok=1 || true
    rm -f "${src_file%.ep}" "${src_file%.ep}_compiled.c"
    if [ "$rs_ok" -eq 0 ] && [ "$ep_ok" -eq 0 ]; then
        pass_case "$name"
    else
        fail_case "$name" "expected reject (ernos_ok=$rs_ok epc_ok=$ep_ok)"
    fi
}

echo "═══ Pillar 1: UTF-8 Runtime, Localized Diagnostics & VS Code Grammar ═══"

cat > "$WORK/utf8_ops.ep" <<'EOF'
To start:
    Let s be "你好世界".
    Let cp be utf8_length(s).
    Let bl be byte_length(s).
    Let pl be the length of s.
    Let sub be utf8_substring(s, 1, 2).
    Let ch be utf8_char_at(s, 2).
    Let code be utf8_codepoint_at(s, 0).
    Let back be utf8_from_codepoint(code).
    Let up_es be string_upper("café niño").
    Let lo_ru be string_lower("ПРИВЕТ ЁЖИК").
    Let tr be string_trim("　hola ").
    Say f"cp={cp} bytes={bl} prose={pl}".
    Say f"sub={sub} ch={ch} back={back}".
    Say f"es={up_es} ru={lo_ru} tr=[{tr}]".
EOF
compile_and_diff "utf8_runtime_parity" "$WORK/utf8_ops.ep" "$(printf 'cp=4 bytes=12 prose=4\nsub=好世 ch=世 back=你\nes=CAFÉ NIÑO ru=привет ёжик tr=[hola]')"

# Localized diagnostics + original Unicode column caret (Spanish & Chinese)
cat > "$WORK/bad_es.ep" <<'EOF'
Idioma: español.
Para empezar:
    Decir variable_inexistente.
EOF
ES_DIAG="$("$ERNOS" check "$WORK/bad_es.ep" 2>&1 || true)"
if echo "$ES_DIAG" | grep -q "Errores de tipo" && echo "$ES_DIAG" | grep -q "Decir variable_inexistente"; then
    pass_case "localized_diag_es"
else
    fail_case "localized_diag_es" "missing Spanish header or source caret"
fi

cat > "$WORK/bad_zh.ep" <<'EOF'
语言: 中文。
开始:
    说 不存在的变量。
EOF
ZH_DIAG="$("$ERNOS" check "$WORK/bad_zh.ep" 2>&1 || true)"
if echo "$ZH_DIAG" | grep -q "类型错误" && echo "$ZH_DIAG" | grep -q "说 不存在的变量"; then
    pass_case "localized_diag_zh"
else
    fail_case "localized_diag_zh" "missing Chinese header or source caret"
fi

if python3 -c "import json; g=json.load(open('$ROOT/ernosplain-syntax/ernosplain.tmLanguage.json')); assert g['scopeName']=='source.ep' and 'language_header' in g['repository']" >/dev/null 2>&1; then
    pass_case "vscode_tmlanguage_10_langs"
else
    fail_case "vscode_tmlanguage_10_langs" "invalid tmLanguage.json"
fi

echo ""
echo "═══ Pillar 2A: Generics & Polymorphic Type Checking ═══"

cat > "$WORK/generics_ok.ep" <<'EOF'
A Box<T> has a value as T.
An Option<T> can be Some with value as T or None.
A Result<T, E> can be Ok with val as T or Err with msg as E.

To identity<T> with x as T returning T:
    give back x.

To wrap_int with n as Number returning Option<Number>:
    give back Some with n.

To start:
    Let b1 be a new Box<Number> with value is 42.
    Let b2 be a new Box<Text> with value is "hello".
    Let i1 be identity(77).
    Let i2 be identity("poly").
    Let opt be wrap_int(99).
    Check opt.
    When Some with v, say f"opt={v}".
    When None, say "none".
    Done.
    Let r be Ok with "done".
    Check r.
    When Ok with s, say f"res={s}".
    When Err with e, say f"err={e}".
    Done.
    Say f"box={b1.value},{b2.value} id={i1},{i2}".
EOF
compile_and_diff "generics_polymorphic_parity" "$WORK/generics_ok.ep" "$(printf 'opt=99\nres=done\nbox=42,hello id=77,poly')"

cat > "$WORK/generics_bad.ep" <<'EOF'
An Option<T> can be Some with value as T or None.
To bad_opt returning Option<Number>:
    give back Some with "not_a_number".
To start:
    Let x be bad_opt().
EOF
expect_both_reject "generics_bad_type_arg_rejected" "$WORK/generics_bad.ep"

echo ""
echo "═══ Pillar 2B: Map Literals & Typed Maps ═══"

cat > "$WORK/maps_ok.ep" <<'EOF'
To start:
    Let prices be {"bread": 700, "pastry": 425, "coffee": 350}.
    Let empty be {}.
    Let b be map_get_val(prices, "bread").
    Let c be map_get_val(prices, "coffee").
    Let sz be map_size(prices).
    Let esz be map_size(empty).
    Say f"bread={b} coffee={c} size={sz} empty={esz}".
EOF
compile_and_diff "map_literals_parity" "$WORK/maps_ok.ep" "bread=700 coffee=350 size=3 empty=0"

cat > "$WORK/maps_bad.ep" <<'EOF'
To start:
    Let m be {"a": 1, "b": "oops"}.
    Say f"{map_size(m)}".
EOF
expect_both_reject "map_literal_heterogeneous_rejected" "$WORK/maps_bad.ep"

echo ""
echo "═══ Pillar 2C: Match Guards, Or-Patterns & Exhaustiveness ═══"

cat > "$WORK/match_ok.ep" <<'EOF'
An Event can be Sale with amount as Number or Refund with amount as Number or Ping or Pong.

To classify with ev as Event returning Text:
    Check ev.
    When Sale with amt if amt > 500, give back "whale".
    When Sale with amt where amt > 100, give back "medium".
    When Sale with amt, give back "small".
    When Ping or Pong, give back "pulse".
    Otherwise, give back "refund".
    Done.
    give back "none".

To start:
    Say classify(Sale with 900).
    Say classify(Sale with 250).
    Say classify(Sale with 40).
    Say classify(Ping).
    Say classify(Pong).
    Say classify(Refund with 50).
    Let n be 2.
    Check n.
    When 1 or 2 or 3 if n == 1, say "one".
    When 1 or 2 or 3, say "two_three".
    Otherwise, say "other".
    Done.
    Let ans be "y".
    Check ans.
    When "yes" or "y", say "ok".
    Otherwise, say "no".
    Done.
EOF
compile_and_diff "match_guards_or_patterns_parity" "$WORK/match_ok.ep" "$(printf 'whale\nmedium\nsmall\npulse\npulse\nrefund\ntwo_three\nok')"

cat > "$WORK/match_nonexhaust.ep" <<'EOF'
A Color can be Red or Green or Blue.
To start:
    Let c be Red.
    Check c.
    When Red, say "red".
    Done.
EOF
RS_WARN="$("$ERNOS" "$WORK/match_nonexhaust.ep" 2>&1 || true)"
EP_WARN="$("$EPC" "$WORK/match_nonexhaust.ep" 2>&1 || true)"
rm -f "$WORK/match_nonexhaust" "$WORK/match_nonexhaust_compiled.c"
if echo "$RS_WARN" | grep -q "Non-exhaustive" && echo "$EP_WARN" | grep -q "Non-exhaustive"; then
    pass_case "match_nonexhaustive_warning_both"
else
    fail_case "match_nonexhaustive_warning_both" "missing Non-exhaustive warning"
fi

cat > "$WORK/match_bad_variant.ep" <<'EOF'
A Color can be Red or Green.
To start:
    Let c be Red.
    Check c.
    When Purple, say "bad".
    Otherwise, say "ok".
    Done.
EOF
expect_both_reject "match_unknown_variant_rejected" "$WORK/match_bad_variant.ep"

echo ""
echo "═══ Pillar 2D: Module Private Visibility Encapsulation ═══"

mkdir -p "$WORK/priv"
cat > "$WORK/priv/mod_a.ep" <<'EOF'
private A Secret has code as Number.
private To helper with x as Number returning Number:
    Let s be a new Secret with code is x + 10.
    give back s.code.
To from_a with x as Number returning Number:
    give back helper(x).
EOF
cat > "$WORK/priv/mod_b.ep" <<'EOF'
Idioma: español.
Privado Una Secret tiene code como Número.
Privado Para helper con x como Número devolviendo Número:
    Sea s es un nuevo Secret con code es x + 100.
    devolver s.code.
Para from_b con x como Número devolviendo Número:
    devolver helper(x).
EOF
cat > "$WORK/priv/main_ok.ep" <<'EOF'
Use "mod_a.ep".
Use "mod_b.ep".
To start:
    Say f"a={from_a(5)} b={from_b(5)}".
EOF
compile_and_diff "module_private_collision_free_parity" "$WORK/priv/main_ok.ep" "a=15 b=105"

cat > "$WORK/priv/main_leak.ep" <<'EOF'
Use "mod_a.ep".
To start:
    Say f"{helper(5)}".
EOF
expect_both_reject "module_private_direct_leak_rejected" "$WORK/priv/main_leak.ep"

cat > "$WORK/priv/main_alias_leak.ep" <<'EOF'
Use "mod_a.ep" as ma.
To start:
    Say f"{ma_helper(5)}".
EOF
expect_both_reject "module_private_alias_leak_rejected" "$WORK/priv/main_alias_leak.ep"

echo ""
echo "═══ Pillar 3A: NLL Borrow Checker Parity (ernos + epc) ═══"

cat > "$WORK/nll_ok.ep" <<'EOF'
define use_ref with borrow lst:
    display "used"
    return 0

define main:
    set a to [10, 20, 30]
    set r to borrow a
    set ok to use_ref(r)
    set a to [99]
    display length_list(a)
    return 0
EOF
compile_and_diff "nll_borrow_expires_before_modify" "$WORK/nll_ok.ep" "$(printf 'used\n1')"

cat > "$WORK/nll_bad.ep" <<'EOF'
define use_ref with borrow lst:
    display "used"
    return 0

define main:
    set a to [10, 20, 30]
    set r to borrow a
    set a to [99]
    set ok to use_ref(r)
    return 0
EOF
expect_both_reject "nll_live_borrow_modify_rejected" "$WORK/nll_bad.ep"

echo ""
echo "═══ Pillar 3B: Multilingual Formatter & Self-Hosted epc to-prose (10 Languages) ═══"

cat > "$WORK/fmt_test.ep" <<'EOF'
define main:
	set x to 7   


	display x
	return 0
EOF
if ! "$ERNOS" format "$WORK/fmt_test.ep" --check >/dev/null 2>&1; then
    "$ERNOS" format "$WORK/fmt_test.ep" >/dev/null
    if "$ERNOS" format "$WORK/fmt_test.ep" --check >/dev/null 2>&1; then
        pass_case "ernos_format_classic_idempotent"
    else
        fail_case "ernos_format_classic_idempotent" "still flagged after format"
    fi
else
    fail_case "ernos_format_classic_idempotent" "failed to detect messy input"
fi

if "$ERNOS" format "$WORK/fmt_test.ep" --prose --lang fr --stdout | grep -q "Langue: français."; then
    pass_case "ernos_format_prose_multilingual"
else
    fail_case "ernos_format_prose_multilingual" "missing French header"
fi

# Compile baseline bakery with epc for byte-identical reference output
cp "$ROOT/examples/bakery.ep" "$WORK/bakery_ref.ep"
"$EPC" "$WORK/bakery_ref.ep" >/dev/null 2>&1
"$WORK/bakery_ref" > "$WORK/bakery_ref.out"
rm -f "$WORK/bakery_ref" "$WORK/bakery_ref_compiled.c"

for lang in en es zh hi pt fr ar de ja ru; do
    out_ep="$WORK/bakery_epc_${lang}.ep"
    if ! "$EPC" to-prose "$ROOT/examples/bakery.ep" --lang "$lang" --verify -o "$out_ep" >/dev/null 2>&1; then
        fail_case "epc_to_prose_${lang}" "epc to-prose --verify failed"
        continue
    fi
    if ! "$EPC" "$out_ep" >/dev/null 2>&1; then
        fail_case "epc_to_prose_${lang}" "epc failed to compile its own translated output"
        continue
    fi
    "${out_ep%.ep}" > "$WORK/bakery_epc_${lang}.out"
    rm -f "${out_ep%.ep}" "${out_ep%.ep}_compiled.c"
    if diff -u "$WORK/bakery_ref.out" "$WORK/bakery_epc_${lang}.out" >/dev/null; then
        pass_case "epc_to_prose_${lang}_verified_and_run"
    else
        fail_case "epc_to_prose_${lang}_verified_and_run" "runtime output differed from English baseline"
    fi
done

echo ""
echo "══════════════════════════════════════════════════"
echo "v2 Hardening Gate: $PASS passed, $FAIL failed"
echo "══════════════════════════════════════════════════"
[ "$FAIL" -eq 0 ]
