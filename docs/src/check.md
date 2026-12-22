# Check your code

```sh
evi check         # everything below
evi check --fix   # and fix the formatting
```

It runs these in order and fails if one of them does:

1. **`evi fmt --check`:** formatting, with StyLua.
2. **`evi lint`:** likely mistakes, with selene.
3. **`evi sourcemap`:** tells the next step where each file is in the game.
4. **`evi analyze`:** types, with luau-lsp.

Each also works alone. Without `--check`, `evi fmt` fixes the files.

They look at `src_dirs` from `evi.toml`. To look at something else, put it after `--`:

```sh
evi fmt -- src/shared
evi lint -- src/shared/Hello.luau
```

[examples/diagnostics](https://github.com/Unreal-Works/evi/tree/master/examples/diagnostics)
is a broken project that shows what the messages look like.

## Settings

Formatting and linting use `stylua.toml` and `selene.toml`, as StyLua and selene do.
The Roblox standard library is part of evi, so `std = "roblox"` works without a
download.

Settings for the type checker go in `evi.toml`:

```toml
[tools.luau_lsp]
args = [
  "--ignore=**/Packages/**",
  "--base-luaurc=.luaurc",
  "--flag:LuauSolverV2=true", # the new type solver
]
```

`evi check` can skip a step:

```toml
[checks]
analyze = false
```

## Requires that aren't found

`evi analyze` alone uses the `sourcemap.json` that is there. After you add or move
files, run `evi sourcemap` first, or `evi check`, which does both. For packages, run
`evi sync`.
