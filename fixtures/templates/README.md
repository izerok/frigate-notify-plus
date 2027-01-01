# Template differential corpus (M2 gate)

Byte-exact gate against Go `text/template`, run by
`crates/fnp-core/tests/template_corpus.rs`. Every entry must render
byte-identical to the Go reference or error in both engines;
DIFF-OUTPUT / SILENT-DIVERGE / RUST-ERRORS-GO-OK all fail the gate.

| File | Contents |
|---|---|
| `samples.json` | 80 TEMPLATE-PARITY samples (default/docs/typical/edge/longtail/invalid/converted) |
| `contexts.json` | 3 contexts (full/minimal/critical), Event struct shape |
| `go-expected.json` | Go 1.26 reference renders for 80×3 = 240 (206 exact, 34 both-error) |
| `samples-m2.json` | 180 M2 battery samples: pipeline/variable/compare/logic/range/with/if-else/index/field-chain/env/escape/trim/printf/literal/define/builtin/error shapes |
| `go-expected-m2.json` | Go reference renders for 180×3 = 540 (384 exact, 156 both-error) |

Regeneration: Go harness in
`refactor-rust/template-parity/scripts/go-harness/main.go` (Event
struct copied from `models/event.go`, `env` = FN_-prefix only),
run with `FN_TOKEN`/`FN_AUTH_BASIC` set to the values in the test.
The M2 expected file was generated with Go 1.22.2, except the three
range-over-integer samples (`m2-range-int`, `m2-range-int-zero`,
`q-range-int-var`), which follow Go ≥1.23 template semantics
(TEMPLATE-PARITY §5, verified on Go 1.26) because Go 1.22 errors
on `{{range 3}}`.

Typed-context contract for callers: `Value::Struct` fields must be
in Go declaration order (whole-struct printing), nil slices are
`Value::NilList`, nil `interface{}` fields are `Value::Null`, and
map values are `Value::Map` (missing key → `Value::Invalid`).
