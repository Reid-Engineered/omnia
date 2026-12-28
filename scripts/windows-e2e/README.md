# Windows download, install and UX end-to-end harness

Used by `.github/workflows/windows-e2e.yml`. This is test infrastructure only.

`package_source` on the workflow:

- `build` — default until a release candidate exists. Build `.msi` and `.zip` from this checkout with `scripts/package-release.ps1`, the same recipe as `.github/workflows/release.yml`
- `latest` — newest GitHub release or pre-release that ships a Windows `.msi` and `.zip`; if none is usable, the newest successful Release workflow artifact; if that is also missing, build from the checked-out commit
- a Release workflow run id — download artifact `omnia-windows-x86_64`
- a release tag — download that release's Windows packages

A package that does not match its published checksum fails the run. The smoke-test scripts come
from this checkout, so a package older than the checkout can miss a file they now require.

The UX driver's screenshots and logs are in the workflow artifact `windows-e2e-ux`. It checks the
minimize, maximize, restore and close buttons by clicking them.

The workspace tests and Windows golden suites run only when the workflow is started by hand with
`golden_suites` ticked. They stay out of pull requests until `RC3` (`docs/release-plan.md`) commits
the Windows reference images. The images they produce are in the artifact `windows-e2e-tests`.
