# Run in CI

A workflow for GitHub Actions that checks and tests a game. Save it as
`.github/workflows/ci.yml`:

```yaml
name: CI

on:
  push:
    branches: [main]
  pull_request:

jobs:
  test:
    runs-on: ubuntu-24.04
    steps:
      - uses: actions/checkout@v7
      # Rustudio needs ALSA, which the runner doesn't have.
      - run: sudo apt-get update && sudo apt-get install -y libasound2t64
      - uses: jdx/mise-action@v5
      - run: evi sync --locked
      - run: evi check
      - run: evi test
        env:
          # GitHub's log shows colors, but isn't a terminal.
          CLICOLOR_FORCE: 1
```

mise-action installs evi and Rustudio from the `mise.toml` in [Install evi](install.md).

Every command here exits with 0 when all is well and with something else when it isn't.

- **`evi sync --locked`** fails if a lockfile is out of date. Leave this step out if you
  have no packages.
- **`evi check`** never changes your files without `--fix`.
- **`evi rbx check`**, if you add it, fails when an asset or a product isn't on Roblox yet.
  It needs [no key](rbx.md#in-ci).
- **`evi test`** doesn't write missing snapshots in CI, but fails.

## Keep the test times

`evi test` shares out the test files by how long they took last time, which a new runner
doesn't know. In a larger project, keep that between runs with a step before `evi test`:

```yaml
      - uses: actions/cache@v6
        with:
          path: ~/.cache/evi/test
          key: evi-test-${{ github.run_id }}
          restore-keys: evi-test-
```
