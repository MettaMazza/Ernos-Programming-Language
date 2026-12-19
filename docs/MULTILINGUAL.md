# Multilingual ErnosPlain (10 Major World Languages)

ErnosPlain lets developers write, read, and translate compiled native programs in **10 of the world's most widely spoken languages**, with **full Unicode identifiers** (variables, functions, structs, fields, enums, variants, and methods), **localized punctuation and digits**, **cross-language module imports**, and **100% parity between both `ernos` (Rust) and self-hosted `epc`**.

## Supported Languages

| Code | Language | Native Header (optional for non-Latin) | Auto-detected without header? | Localized Punctuation / Digits |
|------|----------|----------------------------------------|-------------------------------|--------------------------------|
| `en` | English | `Language: English.` *(default)* | Default (zero overhead) | `.` `,` `0-9` |
| `es` | Spanish (`Español`) | `Idioma: español.` | Header or `--lang es` | `.` `,` `0-9` |
| `zh` | Mandarin Chinese (`中文`) | `语言: 中文。` | **Yes** (Han script) | `。` `，` `、` `：` `；` `（）` `【】` `０-９` |
| `hi` | Hindi (`हिन्दी`) | `भाषा: हिंदी।` | **Yes** (Devanagari script) | `।` `,` `०-९` |
| `pt` | Portuguese (`Português`) | `Idioma: português.` | Header or `--lang pt` | `.` `,` `0-9` |
| `fr` | French (`Français`) | `Langue: français.` | Header or `--lang fr` | `.` `,` `0-9` |
| `ar` | Arabic (`العربية`) | `اللغة: العربية.` | **Yes** (Arabic script) | `،` `؛` `.` `٠-٩` |
| `de` | German (`Deutsch`) | `Sprache: deutsch.` | Header or `--lang de` | `.` `,` `0-9` |
| `ja` | Japanese (`日本語`) | `言語: 日本語。` | **Yes** (Hiragana / Katakana) | `。` `，` `、` `：` `（）` `０-９` |
| `ru` | Russian (`Русский`) | `Язык: русский.` | **Yes** (Cyrillic script) | `.` `,` `0-9` |

List all supported languages from either compiler:

```bash
ernos --list-languages
./epc --list-languages
```

---

## Writing Native Programs

### Spanish (`examples/multilingual/es_tienda.ep`)

```ernos
Idioma: español.

Estructura Artículo tiene nombre (Texto), precio (Número) y existencias (Número).

Para vender sobre Artículo con cantidad (Número) devolviendo Número.
Si cantidad es mayor que mi existencias, devolver 0.
Disminuir mi existencias por cantidad.
Devolver mi precio * cantidad.
Fin.

Para empezar.
Sea café igual a un nuevo Artículo con nombre es "Café de olla", precio es 320 y existencias es 5.
Decir f"Total: {pedir café a vender con 2} céntimos (quedan {café.existencias})".
Devolver 0.
Fin.
```

### Mandarin Chinese (`examples/multilingual/zh_shop.ep` — zero header needed)

```ernos
结构 商品 拥有 名称 (文本)，单价 (整数) 和 库存 (整数)。

定义 出售 于类型 商品 带 数量 (整数) 返回 整数。
如果 数量 大于 我的 库存，返回 ０。
减少 我的 库存 按 数量。
返回 我的 单价 * 数量。
结束。

开始。
设 龙井茶 为 新建 商品 带 名称 是 "西湖龙井"，单价 是 ２００ 和 库存 是 ５。
显示 f"总价: {让 龙井茶 执行 出售 带 ２} 分 (剩余: {龙井茶.库存})"。
返回 ０。
结束。
```

### Hindi (`examples/multilingual/hi_dukan.ep` — zero header needed)

```ernos
संरचना वस्तु रखता नाम (पाठ), कीमत (संख्या) और भंडार (संख्या)।

परिभाषित करो बेचो पर वस्तु साथ मात्रा (संख्या) लौटाए संख्या।
यदि मात्रा अधिक है मेरा भंडार, लौटाओ ०।
घटाओ मेरा भंडार द्वारा मात्रा।
लौटाओ मेरा कीमत * मात्रा।
समाप्त।

शुरू करो।
मान लो चाय बने नया वस्तु साथ नाम है "मसाला चाय", कीमत है १५० और भंडार है ५।
कहो f"कुल: {पूछो चाय को बेचो साथ २} रुपये (शेष: {चाय.भंडार})"।
लौटाओ ०।
समाप्त।
```

### Arabic (`examples/multilingual/ar_matjar.ep` — zero header needed)

```ernos
بنية منتج لها الاسم (نص)، السعر (رقم) و المخزون (رقم).

عرّف بيع على منتج مع الكمية (رقم) يرجع رقم.
إذا الكمية أكبر من خاصتي المخزون، أعد ٠.
أنقص خاصتي المخزون بمقدار الكمية.
أعد خاصتي السعر * الكمية.
انتهى.

ابدأ.
ليكن قهوة يصير جديد منتج مع الاسم هو "قهوة عربية"، السعر هو ٢٥٠ و المخزون هو ٥.
اطبع f"المجموع: {اطلب قهوة إلى بيع مع ٢} فلس (المتبقي: {قهوة.المخزون})".
أعد ٠.
انتهى.
```

See all 9 ready-to-run native examples (with structs, methods, enums, pattern matching, loops, f-strings, and Unicode identifiers) in [`examples/multilingual/`](../examples/multilingual/):

- `es_tienda.ep` (Spanish)
- `zh_shop.ep` (Mandarin Chinese)
- `hi_dukan.ep` (Hindi)
- `pt_loja.ep` (Portuguese)
- `fr_boutique.ep` (French)
- `ar_matjar.ep` (Arabic)
- `de_laden.ep` (German)
- `ja_mise.ep` (Japanese)
- `ru_magazin.ep` (Russian)

Compile and run any of them with **either** compiler — both produce byte-identical output:

```bash
ernos examples/multilingual/zh_shop.ep && ./examples/multilingual/zh_shop
./epc examples/multilingual/zh_shop.ep && ./examples/multilingual/zh_shop
```

For Latin-script files without a language header, pass `--lang <code>`:

```bash
ernos my_app.ep --lang es
./epc my_app.ep --lang fr
```

---

## Cross-Language Translation (`to-prose --lang` & `emit --prose --lang`)

Any ErnosPlain file or project can be losslessly translated between any of the 10 supported languages with AST-verified equivalence (`--verify`):

```bash
# Translate English bakery demo to Spanish with AST verification
ernos to-prose examples/bakery.ep --lang es -o bakery_es.ep --verify

# Translate Spanish right into Mandarin Chinese, Hindi, Arabic, Japanese, Russian...
ernos to-prose bakery_es.ep --lang zh -o bakery_zh.ep --verify
ernos to-prose bakery_zh.ep --lang hi -o bakery_hi.ep --verify
ernos to-prose bakery_hi.ep --lang ar -o bakery_ar.ep --verify

# Translate an entire directory cleanly into French
ernos to-prose ./my_project --lang fr -o ./my_project_fr --verify

# Emit single file to Japanese prose
ernos emit examples/bakery.ep --prose --lang ja -o bakery_ja.ep

# Rust-free self-hosted translation via `epc to-prose` (all 10 languages)
./epc to-prose examples/bakery.ep --lang zh --verify -o bakery_zh.ep
./epc to-prose examples/bakery.ep --lang ru --verify -o bakery_ru.ep

# Multilingual AST-verified formatter (`ernos format`)
ernos format my_file.ep                 # auto-detects Classic vs Fluid Prose and language
ernos format my_file.ep --check         # CI check mode (exits 1 if changes needed)
ernos format my_file.ep --prose --lang fr --stdout
```

Every translation preserves comments, identifiers, string literals, and semantics, and verifies deep AST equivalence when `--verify` is passed.

---

## UTF-8 Text Runtime, Localized Diagnostics & Editor Support

- **Unicode-Aware Text Builtins** (100% parity in both `ernos` and `epc`, while keeping `string_length`/`substring` byte-based for existing scanners):
  - `utf8_length(s)` / Fluid Prose `the length of s` — codepoint count (`utf8_length("你好世界") == 4`)
  - `byte_length(s)` — UTF-8 byte count (`byte_length("你好世界") == 12`)
  - `utf8_substring(s, start, count)` — codepoint-indexed slice
  - `utf8_char_at(s, idx)` — single UTF-8 character at codepoint index
  - `utf8_codepoint_at(s, idx)` & `utf8_from_codepoint(cp)` — Unicode scalar conversion
  - UTF-8-aware `string_upper`, `string_lower` (ASCII, Latin-1 Supplement `es/pt/fr/de`, Latin Extended-A, Cyrillic `ru`), and `string_trim` (including UTF-8 NBSP and CJK fullwidth space `　`).
- **Localized Diagnostics with Original-Source Column Carets**:
  - `ernos` maps every normalized token span back to its exact original Unicode column and renders localized error headers and messages in all 10 languages.
  - `epc` emits localized compilation failure banners for non-English sources.
- **VS Code Grammar & Unicode LSP**:
  - [`ernosplain-syntax/ernosplain.tmLanguage.json`](../ernosplain-syntax/ernosplain.tmLanguage.json) is auto-generated from `i18n/languages.json` to highlight Classic, Fluid Prose, and all 10 world languages (headers, Unicode keywords, localized digits & punctuation).
  - Built-in JSON-RPC 2.0 Language Servers in **both** `ernos lsp` and self-hosted `epc --lsp` support Unicode identifiers, language-aware completions & hover, and localized diagnostics.

---

## Cross-Language Module Imports

Because language detection runs **per module** (and `--lang` applies only to the root file), modules written in different languages can seamlessly import and call each other in a single native binary:

```ernos
Idioma: español.

Usar "zh_math".    # Mandarin Chinese module (auto-detected, no header)
Usar "ru_helper".  # Russian module (auto-detected, no header)
Usar "en_format".  # English module (default)

Para empezar.
Sea rebajado igual a 计算折扣(500, 20).
Sea doblado igual a удвоить(rebajado).
Decir tag_total(doblado).
Devolver 0.
Fin.
```

Both `ernos` and `epc` compile and link all four languages into one native binary with deterministic C symbol mangling (`ep_u_<utf8_hex>` for non-ASCII identifiers; ASCII identifiers stay untouched for C FFI compatibility).

---

## Architecture

- **Single Source of Truth**: [`i18n/languages.json`](../i18n/languages.json) defines all 10 language specifications, disambiguation rules, and prose emission vocabularies (**1,426 rules** total, including localized contract, ghost/lemma, quantifier, totality, zero-GC ownership, exclusive `mut borrow`, dynamic `any <Trait>`, and associated `type` phrases: `It requires`, `It guarantees`, `Maintaining`, `Decreasing`, `It always finishes.`, `Ghost`, `Lemma`, `Assert that`, `By`, `Without GC.`, `for every`, `there exists`, `satisfies`, `mut borrow`, `any`, `type`).
- **Code Generator**: [`tools/gen_i18n.py`](../tools/gen_i18n.py) generates [`src/i18n_tables.rs`](../src/i18n_tables.rs) (for Rust `ernos`), [`ep_i18n_tables.ep`](../ep_i18n_tables.ep) (for self-hosted `epc` including 10-language emit profiles for `epc to-prose`), and [`ernosplain-syntax/ernosplain.tmLanguage.json`](../ernosplain-syntax/ernosplain.tmLanguage.json) (VS Code grammar), guaranteeing zero drift.
- **Zero-Overhead English Fast Path**: Standard English `.ep` files bypass normalization in $O(1)$ without touching a single character.
- **Context-Aware Disambiguation**: Rules are scoped (`stmt`, `infix`, `prefix`, `my_prefix`, `possessive`, `type`, `any`) so single-letter keywords (`y`, `o`, `e`, `a`, `و`, `и`, `в`, `с`, `は`, `を`, `と`, `和`, `或`, `的`) never collide with user variable names, field names after `.`, strings, or comments.
- **Dual LSP Support**: Both `ernos lsp` and self-hosted `epc --lsp` provide JSON-RPC 2.0 editor diagnostics, hover, and completions.
- **Verification**: Run the dedicated parity gates at any time (all pass across both `ernos` and self-hosted `epc`):

```bash
bash tests/run_full_parity_gate.sh
bash tests/run_multilingual_gate.sh
bash tests/run_v2_features_gate.sh
bash tests/run_contracts_gate.sh
bash tests/run_rattle_parity_gate.sh
```
