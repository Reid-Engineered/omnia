# Windows download, install and UX end-to-end harness

Used by `.github/workflows/windows-e2e.yml`. This is test infrastructure only.

`package_source` on the workflow:

- `latest` — newest GitHub release or pre-release that ships a Windows `.msi` and `.zip`; if none is usable, the newest successful Release workflow artifact; if that is also missing, build from the checked-out commit
- `build` — build `.msi` and `.zip` with `scripts/package-release.ps1`, the same recipe as `.github/workflows/release.yml`
- a Release workflow run id — download artifact `omnia-windows-x86_64`
- a release tag — download that release's Windows packages

The UX driver screenshots each step under the workflow artifact `windows-e2e-logs`.
