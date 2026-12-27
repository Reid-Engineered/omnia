# Contributing to Omnia

Thanks for your interest in contributing to Omnia.

## Before you start

Read [AGENTS.md](AGENTS.md) — it holds the authoritative engineering standards, crate boundaries, determinism rules, measurement protocol, and workflow conventions shared by human and agent contributors.

Key rules to keep in mind:

- **Never commit directly to `main`.** Branch from current `main` (`task/<id>-<slug>`, `fix/<slug>`, `chore/<slug>`, or `docs/<slug>`).
- **Respect crate boundaries:** `omnia-doc`, `omnia-circuit`, `omnia-sim`, `omnia-parts`, `omnia-symbols`, `omnia-theme`, and `omnia-agent` must remain free of UI framework dependencies.
- **Determinism:** Never let hash-map or input iteration order affect documents, routes, snaps, or netlists.
- **Do not weaken checks:** Never loosen tolerances, budgets, property-test ranges, or lints to pass CI.
- **Neutral references:** Keep mentions of third-party companies, products, or models strictly factual and attributable (`AGENTS.md` rule 1).

## Local setup

Omnia pins its Rust toolchain in [`rust-toolchain.toml`](rust-toolchain.toml) (`1.98.1`, edition 2024).

```sh
cargo build --locked -p omnia-app -p omnia-cli -p omnia-ngspice-worker
```

To regenerate derived assets when editing design tokens, symbols, or built-in parts:

```sh
cargo xtask tokens
cargo xtask symbols
cargo xtask parts
```

For `ngspice` integration tests locally, build `libngspice` once with `scripts/build-ngspice.sh` (Linux/macOS) or `scripts/build-ngspice.ps1` (Windows).

Install the PII/secrets Git hooks once per clone (RC13). The pre-commit hook scans staged files only; the commit-msg hook scans the message and requires a GitHub noreply author/committer email (`users.noreply.github.com`) or an allowlisted bot address:

```sh
python3 scripts/install-git-hooks.py
```

That command sets `core.hooksPath` to `.githooks` for this clone. To add names or other values that pattern rules cannot catch, copy [`scripts/pii-denylist.example`](scripts/pii-denylist.example) to `scripts/pii-denylist.local` (gitignored) and fill it in. Do not commit the filled-in denylist.

## Standard checks

Every pull request must pass the same checks that CI runs in [`.github/workflows/ci.yml`](.github/workflows/ci.yml):

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p omnia-bench --all-targets --features scene-counts,readback -- -D warnings
cargo test --workspace
cargo deny check
```

If you change `Cargo.lock` or dependencies, also verify the Rust notice generator:

```sh
python3 scripts/generate-rust-notices.py --verify
```

If you touch plans, roadmaps, or `.github/wiki/`, run the wiki generator tests:

```sh
python3 -m unittest discover -s .github/wiki -v
```

## Opening a pull request

- Keep each PR focused on a single task or change.
- Title it `<task id>: <short summary>`, for example `W1.3: snap rules`. Work that is not a roadmap task uses a `chore/`, `docs/` or `fix/` branch.
- Get an independent review before merge, from a different person or model than the author. Reviewers report findings and do not rewrite the change.
- Fill out the PR template with the plan/roadmap IDs implemented, checks run locally vs. left to CI, and any screenshots or measurements.
- Ensure any newly added dependency has an acceptable licence under [`deny.toml`](deny.toml).
