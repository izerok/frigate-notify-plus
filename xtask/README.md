# xtask

- `gen_fixtures.py` — regenerates the R1 fixtures and
  `registry-patterns.json` from the M0 audit materials
  (`FNP_FIXTURE_SRC`); see its header. Not run in CI.
- Build/package/size-gate automation lands with M1 R4. R1 CI carries
  a size-gate placeholder step only (SPEC §4.2 budgets not yet
  enforced).
