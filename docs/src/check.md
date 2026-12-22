# Check your code

```sh
evi check         # everything below
evi check --fix   # and fix the formatting
```

It runs these in order and fails if one of them does:

1. **`evi fmt --check`:** formatting, with StyLua.
2. **`evi lint`:** likely mistakes, with selene.
3. **`evi analyze`:** types, with luau-lsp.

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

The type checker uses opinionated defaults for Roblox development. Change them in `evi.toml`:

```toml
[tools.luau_lsp]
solver = "new"                 # or "old"
ignore = ["**/Generated/**"]
base_luaurc = ".luaurc"
fflags = { LuauFlag = true }
```

`evi check` can skip a step:

```toml
[checks]
analyze = false
```
