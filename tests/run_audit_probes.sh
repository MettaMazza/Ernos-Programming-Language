#!/usr/bin/env bash
# run_audit_probes.sh — ASan + UBSan adversarial regression suite covering both
# the Rust reference compiler (./target/release/ernos) and the self-hosted
# compiler (./epc).
#
# Every runnable probe is compiled and executed under AddressSanitizer +
# UndefinedBehaviorSanitizer for BOTH compilers (using `ernos --asan` and
# compiling `epc`'s emitted C with `-O2 -fsanitize=address,undefined`).
# Every rejection probe must be rejected at compile time by BOTH compilers.
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

if [ ! -x ./target/release/ernos ]; then echo "build the Rust compiler first (cargo build --release)"; exit 1; fi
if [ ! -x ./epc ]; then echo "build epc first (./target/release/ernos epc.ep)"; exit 1; fi

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

CC="${CC:-clang}"
# Suppress LSan exit-time noise on detached pthreads while enforcing all ASan
# memory-safety checks (UAF, double-free, heap/stack/global buffer overflow)
# and UBSan undefined-behavior checks.
export ASAN_OPTIONS="detect_leaks=0:halt_on_error=1"
export UBSAN_OPTIONS="print_stacktrace=1:halt_on_error=1"

PASS=0
FAIL=0

run_probe() {
    local name="$1"
    local expected="$2"
    local src="$3"

    local pdir="$WORK/$name"
    mkdir -p "$pdir/r" "$pdir/e"
    # Symlink stdlib so bare stdlib imports (crypto, static_server, etc.) resolve
    ln -s "$ROOT/stdlib" "$pdir/r/stdlib"
    ln -s "$ROOT/stdlib" "$pdir/e/stdlib"

    printf '%s\n' "$src" > "$pdir/r/${name}.ep"
    printf '%s\n' "$src" > "$pdir/e/${name}.ep"

    # 1. Rust compiler with --asan (ASan + UBSan)
    if ! (cd "$pdir/r" && "$ROOT/target/release/ernos" "${name}.ep" --asan > compile.log 2>&1); then
        echo "FAIL  $name (ernos compile failed)"
        tail -15 "$pdir/r/compile.log" | sed 's/^/    /'
        FAIL=$((FAIL + 1))
        return
    fi
    local r_out
    if ! r_out=$(cd "$pdir/r" && perl -e 'alarm 20; exec @ARGV' "./${name}" 2>&1); then
        echo "FAIL  $name (ernos ASan/UBSan runtime failure)"
        echo "$r_out" | head -20 | sed 's/^/    /'
        FAIL=$((FAIL + 1))
        return
    fi
    if [ "$r_out" != "$expected" ]; then
        echo "FAIL  $name (ernos output mismatch)"
        echo "    expected: $(printf '%s' "$expected" | tr '\n' '|')"
        echo "    actual:   $(printf '%s' "$r_out" | tr '\n' '|')"
        FAIL=$((FAIL + 1))
        return
    fi

    # 2. Self-hosted compiler -> recompile emitted C with ASan + UBSan
    if ! (cd "$pdir/e" && "$ROOT/epc" "${name}.ep" > compile.log 2>&1); then
        echo "FAIL  $name (epc compile failed)"
        tail -15 "$pdir/e/compile.log" | sed 's/^/    /'
        FAIL=$((FAIL + 1))
        return
    fi
    if ! "$CC" -O2 -fsanitize=address,undefined -fno-omit-frame-pointer -g \
            "$pdir/e/${name}_compiled.c" -o "$pdir/e/${name}_asan" -lpthread > "$pdir/e/asan_cc.log" 2>&1; then
        echo "FAIL  $name (epc ASan C compile failed)"
        tail -15 "$pdir/e/asan_cc.log" | sed 's/^/    /'
        FAIL=$((FAIL + 1))
        return
    fi
    local e_out
    if ! e_out=$(cd "$pdir/e" && perl -e 'alarm 20; exec @ARGV' "./${name}_asan" 2>&1); then
        echo "FAIL  $name (epc ASan/UBSan runtime failure)"
        echo "$e_out" | head -20 | sed 's/^/    /'
        FAIL=$((FAIL + 1))
        return
    fi
    if [ "$e_out" != "$expected" ]; then
        echo "FAIL  $name (epc output mismatch)"
        echo "    expected: $(printf '%s' "$expected" | tr '\n' '|')"
        echo "    actual:   $(printf '%s' "$e_out" | tr '\n' '|')"
        FAIL=$((FAIL + 1))
        return
    fi

    echo "PASS  $name (ernos+epc ASan/UBSan)"
    PASS=$((PASS + 1))
}

reject_probe() {
    local name="$1"
    local src="$2"

    local pdir="$WORK/$name"
    mkdir -p "$pdir/r" "$pdir/e"
    printf '%s\n' "$src" > "$pdir/r/${name}.ep"
    printf '%s\n' "$src" > "$pdir/e/${name}.ep"

    local r_rc=0 e_rc=0
    (cd "$pdir/r" && "$ROOT/target/release/ernos" "${name}.ep" > compile.log 2>&1) || r_rc=$?
    (cd "$pdir/e" && "$ROOT/epc" "${name}.ep" > compile.log 2>&1) || e_rc=$?

    if [ "$r_rc" -eq 0 ] || [ "$e_rc" -eq 0 ]; then
        echo "FAIL  $name (expected compile rejection: ernos_rc=$r_rc epc_rc=$e_rc)"
        FAIL=$((FAIL + 1))
        return
    fi
    echo "PASS  $name (rejected by both)"
    PASS=$((PASS + 1))
}

# 01: Return struct holding local List (no L_cleanup UAF)
run_probe "01_return_struct_local_list" "123" '
define structure Holder:
    field items as List

define make_holder:
    set xs to create_list()
    set ok to append_list(xs and 123)
    set h to create Holder:
        items is xs
    return h

define main:
    set h to make_holder()
    display get_list(h.items and 0)
    return 0
'

# 02b: Heap string inside Enum across GC churn (EP_OBJ_ENUM tracing)
run_probe "02b_enum_str_gc_churn" "hello_survivor" '
define choice Boxed:
    variant Held with text as Str
    variant Empty

define main:
    set s to concat("hello_" and "survivor")
    set e to Held with s
    set s to ""
    set i to 0
    repeat while i < 3000:
        set tmp to concat("garbage_" and int_to_string(i))
        set i to i + 1
    check e:
        if Held with t:
            display t
        if Empty:
            display "empty"
    return 0
'

# 03: Struct field DynStr assigned static literal (no free() on rodata)
run_probe "03_struct_dynstr_static" "static_literal" '
define structure Note:
    field text as DynStr

define main:
    set n to create Note:
        text is "static_literal"
    display n.text
    return 0
'

# 03b: Struct field DynStr assigned heap string + GC (no double-free)
run_probe "03b_struct_dynstr_heap_gc" "done" '
define structure Note:
    field text as DynStr

define make_note:
    set n to create Note:
        text is concat("heap_" and "string")
    return 0

define main:
    set i to 0
    repeat while i < 500:
        set ok to make_note()
        set i to i + 1
    display "done"
    return 0
'

# 04: StructCreate evaluates later field causing GC churn (early register + root)
run_probe "04_struct_create_field_gc" $'7\n4999' '
define structure Leaf:
    field val as Int

define structure Pair:
    field first as Leaf
    field second as Int

define make_leaf with n as Int:
    set l to create Leaf:
        val is n
    return l

define churn:
    set last to 0
    set i to 0
    repeat while i < 5000:
        set tmp to create Leaf:
            val is i
        set last to tmp.val
        set i to i + 1
    return last

define main:
    set p to create Pair:
        first is make_leaf(7)
        second is churn()
    display p.first.val
    display p.second
    return 0
'

# 06: IEEE-754 float comparisons, -0.0, Int-Float comparison, NaN, sci notation
run_probe "06_float_comparisons" $'ok1\nok2\nok3\nok4\nok5' '
define main:
    if -2.0 < -1.0:
        display "ok1"
    set z to -0.0
    if (1.0 / z) < 0.0:
        display "ok2"
    if 1.0 == 1:
        display "ok3"
    set nan to 0.0 / 0.0
    if not (nan == nan):
        display "ok4"
    set sci to 1.5e2
    if sci == 150.0:
        display "ok5"
    return 0
'

# 07: C keywords and libc names as local identifiers
run_probe "07_c_keyword_identifiers" "52" '
define main:
    set time to 42
    set double to 7
    set default to 3
    display time + double + default
    return 0
'

# 08: Optimizer side-effect preservation, lowercase globals, CSE field invalidation, loop unroll list literal, !!x
run_probe "08_optimizer_and_globals" $'2\n8\n0\n3\n11\n100\n0\n1\n2\n1' '
set counter to 0

define structure Box:
    field val as Int

define bump:
    set counter to counter + 1
    return counter

define main:
    set a to bump() * 2
    set b to bump() * 4
    set c to bump() * 0
    display a
    display b
    display c
    display counter

    set p to create Box:
        val is 10
    set x to p.val + 1
    set p.val to 99
    set y to p.val + 1
    display x
    display y

    set i to 0
    repeat while i < 3:
        set xs to [i]
        display get_list(xs and 0)
        set i to i + 1

    set v to 5
    if (not (not v)) == 1:
        display 1
    else:
        display 0
    return 0
'

# 09: Return Str variable from returning Int function -> rejected by both
reject_probe "09_return_str_var_from_int" '
define bad returning Int:
    set s to "half"
    return s

define main:
    display bad()
    return 0
'

# 10: Use-after-move inside a struct method -> rejected by both
reject_probe "10_use_after_move_in_method" '
define structure Box:
    field x as Int

define bad on Box:
    set xs to create_list()
    set ch to channel
    send xs to ch
    display length_list(xs)

define main:
    set b to create Box:
        x is 1
    set r to b.bad()
    return 0
'

# 11: Returning borrowed reference to local -> rejected by both
reject_probe "11_return_borrowed_local" '
define bad:
    set xs to create_list()
    set r to borrow xs
    return r

define main:
    set x to bad()
    return 0
'

# 12: Sending borrowed variable to spawned thread -> rejected by both
reject_probe "12_send_borrowed_var_spawn" '
define worker with xs:
    display length_list(xs)
    return 0

define main:
    set xs to create_list()
    set r to borrow xs
    spawn worker(r)
    return 0
'

# 13: Contextual keywords must NOT alias variable print to show -> rejected by both
reject_probe "13_keyword_no_alias" '
define main:
    set print to 77
    display show
    return 0
'

# 14: Map large integer keys (> 0x100000) and control-char string keys (no SIGSEGV)
run_probe "14_map_large_int_keys" $'99\n42' '
define main:
    set m to create_map()
    set ok to map_insert(m and 2000000 and 99)
    set ok to map_insert(m and "\tkey" and 42)
    display map_get_val(m and 2000000)
    display map_get_val(m and "\tkey")
    return 0
'

# 15: Malformed JSON trailing backslash (no global/heap buffer overflow)
run_probe "15_json_trailing_backslash" "ok" '
define main:
    set s to json_get_string("{\"a\":\"hello\\" and "a")
    display "ok"
    return 0
'

# 16: Match wildcard arm (`if _:`) on Enum
run_probe "16_match_wildcard_arm" "other" '
define choice Color:
    variant Red
    variant Green
    variant Blue

define main:
    set c to Blue
    check c:
        if Red:
            display "red"
        if _:
            display "other"
    return 0
'

# 17: Spawn local list to thread (no UAF when spawner returns)
run_probe "17_spawn_local_list" "777" '
define worker with xs and ch:
    set v to get_list(xs and 0)
    send v to ch
    return 0

define launcher with ch:
    set xs to create_list()
    set ok to append_list(xs and 777)
    spawn worker(xs and ch)
    return 0

define main:
    set ch to channel
    set ok to launcher(ch)
    set res to receive from ch
    display res
    return 0
'

# 20: stdlib/crypto get_byte(-2) and pure-C SHA-256 (no OpenSSL needed)
run_probe "20_crypto_get_byte_and_sha256" $'feffffffffffffff\nba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad' '
import "crypto"

define main:
    set hex to ""
    set i to 0
    repeat while i < 8:
        set b to get_byte(-2 and i)
        set hex to concat(hex and byte_to_hex(b))
        set i to i + 1
    display hex
    display crypto_sha256("abc")
    return 0
'

# 21: Passing Int literal to List parameter -> rejected by both
reject_probe "21_int_to_list_param" '
define bad with xs as List:
    display length_list(xs)
    return 0

define main:
    set r to bad(9999999)
    return 0
'

# 22: Inliner handles ListLiteral substitution cleanly
run_probe "22_inline_list_literal" "42" '
define wrap with x as Int returning List:
    return [x]

define main:
    set xs to wrap(42)
    display get_list(xs and 0)
    return 0
'

# 23: Closure capturing heap string across GC churn (EP_OBJ_CLOSURE tracing)
run_probe "23_closure_capture_gc_churn" "hello_captured_world" '
define main:
    set s to concat("hello_" and "captured")
    set f to given x:
        return concat(s and x)
    set s to ""
    set i to 0
    repeat while i < 3000:
        set tmp to concat("g_" and int_to_string(i))
        set i to i + 1
    display f("_world")
    return 0
'

# 24: Multi-argument call GC safety (arg 1 survives GC triggered while evaluating arg 2)
run_probe "24_multi_arg_call_gc_safety" "left:right" '
define make_str with p:
    return concat(p and "")

define churn_and_str with p:
    set i to 0
    repeat while i < 3000:
        set tmp to concat("churn_" and int_to_string(i))
        set i to i + 1
    return concat(p and "")

define join2 with a as Str and b as Str returning Str:
    return concat(concat(a and ":") and b)

define main:
    display join2(make_str("left") and churn_and_str("right"))
    return 0
'

# 25: Early return inside for-each + Result try propagation keeps GC root stack balanced
run_probe "25_early_return_gc_root_balance" $'10\nfound' '
define choice Res:
    variant Ok with v as Int
    variant Err with msg as Str

define step with n as Int returning Res:
    if n < 0:
        return Err with "neg"
    return Ok with n + 10

define run_try with n as Int returning Res:
    set v to try step(n)
    return Ok with v

define find_first with target as Int:
    for each x in [1, 2, 3, 4, 5]:
        set tmp to concat("iter_" and int_to_string(x))
        if x == target:
            return "found"
    return "missing"

define main:
    set r to run_try(0)
    check r:
        if Ok with v:
            display v
        if Err with m:
            display m
    set i to 0
    set res to ""
    repeat while i < 500:
        set res to find_first(3)
        set i to i + 1
    display res
    return 0
'

# 26: Canonical realpath import deduplication (same module via two relative paths)
pdir26="$WORK/26_import_realpath"
mkdir -p "$pdir26/r/sub" "$pdir26/e/sub"
cat > "$pdir26/r/sub/helper.ep" <<'EOF'
define helper_val:
    return 42
EOF
cp "$pdir26/r/sub/helper.ep" "$pdir26/e/sub/helper.ep"
cat > "$pdir26/r/main.ep" <<'EOF'
import "sub/helper"
import "sub/../sub/helper"

define main:
    display helper_val()
    return 0
EOF
cp "$pdir26/r/main.ep" "$pdir26/e/main.ep"
ok26=1
if ! (cd "$pdir26/r" && "$ROOT/target/release/ernos" main.ep --asan > compile.log 2>&1 && ./main > out.txt 2>&1 && [ "$(cat out.txt)" = "42" ]); then
    echo "FAIL  26_import_realpath (ernos)"
    ok26=0
fi
if [ $ok26 -eq 1 ]; then
    if ! (cd "$pdir26/e" && "$ROOT/epc" main.ep > compile.log 2>&1 && "$CC" -O2 -fsanitize=address,undefined -fno-omit-frame-pointer -g main_compiled.c -o main_asan -lpthread > asan_cc.log 2>&1 && ./main_asan > out.txt 2>&1 && [ "$(cat out.txt)" = "42" ]); then
        echo "FAIL  26_import_realpath (epc)"
        ok26=0
    fi
fi
if [ $ok26 -eq 1 ]; then
    echo "PASS  26_import_realpath (ernos+epc ASan/UBSan)"
    PASS=$((PASS + 1))
else
    FAIL=$((FAIL + 1))
fi

# 27: static_server query stripping and symlink containment check
pdir27="$WORK/27_static_server_security"
mkdir -p "$pdir27/root" "$pdir27/outside"
echo "secret" > "$pdir27/outside/secret.txt"
echo "public" > "$pdir27/root/index.html"
ln -s "$pdir27/outside/secret.txt" "$pdir27/root/escape.txt"
run_probe "27_static_server_security" $'/index.html\n1\n0' "
import \"static_server\"

define main:
    display sanitize_path(\"/index.html?v=1#frag\")
    display is_path_within_root(\"${pdir27}/root\" and \"${pdir27}/root/index.html\")
    display is_path_within_root(\"${pdir27}/root\" and \"${pdir27}/root/escape.txt\")
    return 0
"

TOTAL=$((PASS + FAIL))
echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
echo "  audit probes (ASan/UBSan): $PASS/$TOTAL passed, $FAIL failed"
echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
[ "$FAIL" -eq 0 ]
