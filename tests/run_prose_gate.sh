#!/usr/bin/env bash
# Fluid Prose English v1 ASan/UBSan Parity Gate
#
# Compiles and runs a comprehensive suite of Inform 7-style Fluid Prose programs
# AND backwards-compatibility regressions under BOTH:
#   1. `ernos --asan` (Rust reference compiler with ASan+UBSan)
#   2. `./epc` + `clang -O2 -fsanitize=address,undefined` (self-hosted compiler)
#
# Asserts exit 0, zero sanitizer errors, and byte-identical stdout on every test.

set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
ERNOS="${ERNOS:-$ROOT/target/release/ernos}"
EPC="${EPC:-$ROOT/epc}"

if [[ ! -x "$ERNOS" ]]; then
    echo "ERROR: $ERNOS not found. Build with cargo build --release first." >&2
    exit 1
fi
if [[ ! -x "$EPC" ]]; then
    echo "ERROR: $EPC not found. Build epc first." >&2
    exit 1
fi

TMPDIR="$(mktemp -d /tmp/ernos_prose_gate.XXXXXX)"
trap 'rm -rf "$TMPDIR" /tmp/ernos_prose_gate_io.txt /tmp/ernos_bakery_prose_receipt.txt' EXIT

PASS=0
FAIL=0

run_prose_case() {
    local name="$1"
    local expected="$2"
    local src="$3"

    local f="$TMPDIR/${name}.ep"
    printf '%s\n' "$src" > "$f"

    local r_out="$TMPDIR/${name}.rust.out"
    local e_out="$TMPDIR/${name}.epc.out"
    local exp_f="$TMPDIR/${name}.exp.out"
    printf '%s\n' "$expected" > "$exp_f"

    # 1. Rust compiler with ASan/UBSan
    if ! "$ERNOS" "$f" --asan >"$TMPDIR/${name}.rust.build" 2>&1; then
        echo "FAIL  $name (ernos compile failed)"
        cat "$TMPDIR/${name}.rust.build"
        FAIL=$((FAIL + 1))
        return
    fi
    if ! "$TMPDIR/${name}" >"$r_out" 2>"$TMPDIR/${name}.rust.err"; then
        echo "FAIL  $name (ernos binary crashed/non-zero)"
        cat "$TMPDIR/${name}.rust.err"
        FAIL=$((FAIL + 1))
        return
    fi
    rm -f "$TMPDIR/${name}" "$TMPDIR/${name}_compiled.c"

    # 2. Self-hosted epc + clang ASan/UBSan
    if ! "$EPC" "$f" >"$TMPDIR/${name}.epc.build" 2>&1; then
        echo "FAIL  $name (epc compile failed)"
        cat "$TMPDIR/${name}.epc.build"
        FAIL=$((FAIL + 1))
        return
    fi
    if ! clang -O2 -fsanitize=address,undefined -fno-omit-frame-pointer \
        -o "$TMPDIR/${name}_epc" "$TMPDIR/${name}_compiled.c" -lm -lpthread \
        >"$TMPDIR/${name}.clang.err" 2>&1; then
        echo "FAIL  $name (epc clang ASan compile failed)"
        cat "$TMPDIR/${name}.clang.err"
        FAIL=$((FAIL + 1))
        return
    fi
    if ! "$TMPDIR/${name}_epc" >"$e_out" 2>"$TMPDIR/${name}.epc.err"; then
        echo "FAIL  $name (epc binary crashed/non-zero)"
        cat "$TMPDIR/${name}.epc.err"
        FAIL=$((FAIL + 1))
        return
    fi
    rm -f "$TMPDIR/${name}" "$TMPDIR/${name}_epc" "$TMPDIR/${name}_compiled.c"

    if ! diff -u "$exp_f" "$r_out" >"$TMPDIR/${name}.rdiff" 2>&1; then
        echo "FAIL  $name (ernos output mismatch)"
        cat "$TMPDIR/${name}.rdiff"
        FAIL=$((FAIL + 1))
        return
    fi
    if ! diff -u "$r_out" "$e_out" >"$TMPDIR/${name}.ediff" 2>&1; then
        echo "FAIL  $name (ernos vs epc parity mismatch)"
        cat "$TMPDIR/${name}.ediff"
        FAIL=$((FAIL + 1))
        return
    fi

    echo "PASS  $name"
    PASS=$((PASS + 1))
}

# 01: Implicit main, variables, arithmetic prose verbs
run_prose_case "01_vars_and_math" "10
15
12
24
6
99" '
Remember total is 10.
Say total.
Add 5 to total.
Say total.
Subtract 3 from total.
Say total.
Multiply total by 2.
Say total.
Divide total by 4.
Say total.
Put 99 into total.
Say total.
'

# 02: Structs, possessives, `the <field> of <obj>`, methods
run_prose_case "02_structs_and_possessives" "Item: Muffin
Price: 300
Stock after: 7
Nested: 42" '
A Box has a code as Number.
A Wrapper has an inner as Box.
A Treat has a name as Text, a price as Number, and a stock as Number.

To restock on a Treat with amount as Number.
Increase self'\''s stock by amount.
Done.

Remember m is a new Treat with name "Muffin", price 300, and stock 5.
Say "Item: " joined with m'\''s name.
Say "Price: " joined with the price of m.
Ask m to restock with 3.
Decrease the stock of m by 1.
Say "Stock after: " joined with m'\''s stock.

Let b be a new Box with code 42.
Let w be a new Wrapper with inner b.
Say "Nested: " joined with w'\''s inner'\''s code.
'

# 03: Enums, flat Check / When / Otherwise / Done, single-clause When ... is ...
run_prose_case "03_enums_and_check" "cash
card 9876
other
matched cash" '
A Pay can be Cash, Card with num as Text, or Voucher.

To label with p as Pay returning Text.
Check p.
When Cash, give back "cash".
When Card with d, give back "card " joined with d.
Otherwise, give back "other".
Done.

Say call label with a Cash.
Say call label with a Card with "9876".
Say call label with a Voucher.
Let p0 be a Cash.
When p0 is Cash, say "matched cash".
'

# 04: Conditionals, Unless, Otherwise if, predicates (empty/even/odd/positive/negative/zero/above/below)
run_prose_case "04_conditions_and_predicates" "empty
non-empty
even
odd
pos
neg
zero
over
under
unless ok
or ok" '
Let xs be an empty list.
If xs is empty, say "empty".
Append 10 to xs.
If xs is not empty, say "non-empty".
Let a be 4.
Let b be 5.
If a is even, say "even".
If b is odd, say "odd".
If a is positive, say "pos".
Let neg be -3.
If neg is negative, say "neg".
Let z be 0.
If z is zero, say "zero".
If a is above 2, say "over".
If a is below 10, say "under".
Unless a is zero, say "unless ok".
If a is 99 or b is 5, say "or ok".
'

# 05: Flat multi-sentence If / Otherwise if / Otherwise / Done & semicolon chaining
run_prose_case "05_flat_blocks_and_semicolons" "mid
chain1
chain2
100" '
Let score be 75.
If score is above 90.
Say "high".
Otherwise if score is at least 70.
Say "mid".
Otherwise.
Say "low".
Done.

Let v be 0.
If score is 75, say "chain1"; say "chain2"; change v to 100.
Say v.
'

# 06: Loops — Repeat N times, For each from a to b, Until, skip/stop safety
run_prose_case "06_loops_and_skip_safety" "15
12
20
4" '
Let sum be 0.
For each i from 1 to 5, add i to sum.
Say sum.

# Verify skip/continue never infinite-loops in synthetic For-from-to and Repeat-N-times
Let evens be 0.
For each k from 1 to 6.
If k is odd, skip.
Add k to evens.
Done.
Say evens.

Let ticks be 0.
Repeat 4 times.
Increase ticks by 5.
Done.
Say ticks.

Let c be 0.
Until c is at least 4.
Increase c by 1.
Done.
Say c.
'

# 07: Lists, first/last/item N, length/count/size/number of items, remove, put into list
run_prose_case "07_lists_and_collections" "3
alpha
gamma
beta
4
delta
3
gamma" '
Let words be a list of "alpha", "beta", and "gamma".
Say the length of words.
Say the first item of words.
Say the last item of words.
Say the item 1 of words.
Put "delta" into the list words.
Say the number of items in words.
Say the last element of words.
Remove the item 1 from words.
Say the count of words.
Say the item 1 of words.
'

# 08: Strings (joined with, contains, uppercase, lowercase, trimmed) & File I/O
run_prose_case "08_strings_and_file_io" "HELLO WORLD
hello world
clean
yes-contains
saved-prose-42" '
Say the uppercase of "hello world".
Say the lowercase of "HELLO WORLD".
Say the trimmed "  clean  ".
If "fresh bread" contains "bread", say "yes-contains".
Write "saved-prose-" joined with 42 to the file "/tmp/ernos_prose_gate_io.txt".
Let back be read the file "/tmp/ernos_prose_gate_io.txt".
Say back.
'

# 09: Blank-line paragraph termination, comma-body To functions, To start, comma args
run_prose_case "09_paragraphs_and_to_start" "25
14" '
To double_plus with x as Number, y as Number returning Number, give back x * 2 + y.

To compute with a as Number and b as Number returning Number.
Let r be double_plus(a, b).
Give back r.

To start.
Say compute(10, 5).
Say call double_plus with 5 and 4.
Done.
'

# 10: Closures in prose + yes/no booleans
run_prose_case "10_closures_and_yes_no" "42
flag true" '
To apply with f and x as Number returning Number, give back f(x).

Let triple be given n, give back n * 3.
Say apply(triple, 14).
Let ready be yes.
Let broken be no.
If ready is yes and broken is no, say "flag true".
'

# 11: Backwards-compatibility regression — prose words used as ordinary variables
run_prose_case "11_backwards_compat_vars" "45" '
define main:
    set a to 1
    set the to 2
    set add to 3
    set count to 4
    set done to 5
    set end to 6
    set say to 7
    set item to 8
    set times to 9
    display a + the + add + count + done + end + say + item + times
    return 0
'

# 12: Flagship demo examples/bakery_prose.ep parity under ASan/UBSan
echo "--- Checking examples/bakery_prose.ep parity ---"
if "$ERNOS" "$ROOT/examples/bakery_prose.ep" --asan >"$TMPDIR/bakery.rust.build" 2>&1 \
   && "$ROOT/examples/bakery_prose" >"$TMPDIR/bakery.rust.out" 2>"$TMPDIR/bakery.rust.err"; then
    rm -f "$ROOT/examples/bakery_prose" "$ROOT/examples/bakery_prose_compiled.c"
    if "$EPC" "$ROOT/examples/bakery_prose.ep" >"$TMPDIR/bakery.epc.build" 2>&1 \
       && clang -O2 -fsanitize=address,undefined -fno-omit-frame-pointer \
          -o "$TMPDIR/bakery_prose_epc" "$ROOT/examples/bakery_prose_compiled.c" -lm -lpthread \
          >"$TMPDIR/bakery.clang.err" 2>&1 \
       && "$TMPDIR/bakery_prose_epc" >"$TMPDIR/bakery.epc.out" 2>"$TMPDIR/bakery.epc.err"; then
        rm -f "$ROOT/examples/bakery_prose" "$ROOT/examples/bakery_prose_compiled.c"
        if diff -u "$TMPDIR/bakery.rust.out" "$TMPDIR/bakery.epc.out" >"$TMPDIR/bakery.diff" 2>&1; then
            echo "PASS  12_bakery_prose_flagship"
            PASS=$((PASS + 1))
        else
            echo "FAIL  12_bakery_prose_flagship (ernos vs epc diff)"
            cat "$TMPDIR/bakery.diff"
            FAIL=$((FAIL + 1))
        fi
    else
        echo "FAIL  12_bakery_prose_flagship (epc build/run failed)"
        cat "$TMPDIR/bakery.epc.build" "$TMPDIR/bakery.clang.err" "$TMPDIR/bakery.epc.err" 2>/dev/null || true
        rm -f "$ROOT/examples/bakery_prose" "$ROOT/examples/bakery_prose_compiled.c"
        FAIL=$((FAIL + 1))
    fi
else
    echo "FAIL  12_bakery_prose_flagship (ernos build/run failed)"
    cat "$TMPDIR/bakery.rust.build" "$TMPDIR/bakery.rust.err" 2>/dev/null || true
    rm -f "$ROOT/examples/bakery_prose" "$ROOT/examples/bakery_prose_compiled.c"
    FAIL=$((FAIL + 1))
fi

# 13: Fluid Prose v1.1 — my/me in methods, prose list writes, condition-safe ask-with, blank lines in To...Done.
run_prose_case "13_v1_1_my_me_list_writes_and_paragraphs" "gold:15
slot0:12
slot1:99
slot2:3
ok" '
A Pouch has a gold as Number and a slots as List.

To has_slot on a Pouch with idx as Number returning Number.
If the item idx of my slots is positive, give back 1.
Give back 0.
Done.

To upgrade on a Pouch with idx as Number.
Increase my gold by 10.

# Blank line above is allowed because this To rule ends explicitly with Done.
If ask me to has_slot with idx is 1 and my gold is at least 10.
Change the item idx of my slots to 99.
Change the first item of my slots to 7.
Increase the first item of my slots by 5.
Done.
Done.

Let p be a new Pouch with gold 5, slots a list of 1, 2, and 3.
Ask p to upgrade with 1.
Say "gold:" joined with p'\''s gold.
Say "slot0:" joined with the item 0 of p'\''s slots.
Say "slot1:" joined with the item 1 of p'\''s slots.
Say "slot2:" joined with the item 2 of p'\''s slots.
If ask p to has_slot with 1 is 1 and p'\''s gold is 15, say "ok".
'

# 14: Plain-English diagnostics on both compilers (stray Done. + '+' on Text hint)
echo "--- Checking plain-English diagnostics (ernos + epc) ---"
cat > "$TMPDIR/err_done.ep" << 'EOF'
Say "hi".
Done.
EOF
cat > "$TMPDIR/err_str_plus.ep" << 'EOF'
Let s be "Score: " + 5.
Say s.
EOF
DIAG_OK=1
if "$ERNOS" "$TMPDIR/err_done.ep" >"$TMPDIR/err_done.r" 2>&1; then
    echo "FAIL  14_plain_english_diagnostics (ernos accepted stray Done.)"
    DIAG_OK=0
elif ! grep -q "outside of any open block" "$TMPDIR/err_done.r"; then
    echo "FAIL  14_plain_english_diagnostics (ernos stray Done. missing plain-English message)"
    cat "$TMPDIR/err_done.r"
    DIAG_OK=0
fi
if "$EPC" "$TMPDIR/err_done.ep" >"$TMPDIR/err_done.e" 2>&1; then
    echo "FAIL  14_plain_english_diagnostics (epc accepted stray Done.)"
    DIAG_OK=0
elif ! grep -q "outside of any open block" "$TMPDIR/err_done.e"; then
    echo "FAIL  14_plain_english_diagnostics (epc stray Done. missing plain-English message)"
    cat "$TMPDIR/err_done.e"
    DIAG_OK=0
fi
if "$ERNOS" "$TMPDIR/err_str_plus.ep" >"$TMPDIR/err_sp.r" 2>&1; then
    echo "FAIL  14_plain_english_diagnostics (ernos accepted Text + Number)"
    DIAG_OK=0
elif ! grep -q "joined with" "$TMPDIR/err_sp.r"; then
    echo "FAIL  14_plain_english_diagnostics (ernos Text+Number missing joined-with hint)"
    cat "$TMPDIR/err_sp.r"
    DIAG_OK=0
fi
if "$EPC" "$TMPDIR/err_str_plus.ep" >"$TMPDIR/err_sp.e" 2>&1; then
    echo "FAIL  14_plain_english_diagnostics (epc accepted Text + Number)"
    DIAG_OK=0
elif ! grep -q "joined with" "$TMPDIR/err_sp.e"; then
    echo "FAIL  14_plain_english_diagnostics (epc Text+Number missing joined-with hint)"
    cat "$TMPDIR/err_sp.e"
    DIAG_OK=0
fi
if [[ $DIAG_OK -eq 1 ]]; then
    echo "PASS  14_plain_english_diagnostics"
    PASS=$((PASS + 1))
else
    FAIL=$((FAIL + 1))
fi

echo ""
echo "Fluid Prose ASan/UBSan parity gate: $PASS passed, $FAIL failed"
if [[ $FAIL -ne 0 ]]; then
    exit 1
fi
