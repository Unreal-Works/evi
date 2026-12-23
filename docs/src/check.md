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

The defaults are made for Roblox: StyLua's own style, selene with the Roblox standard
library, and strict types. Change them in `evi.toml`:

```toml
[fmt]
indent_type = "Spaces"
sort_requires = { enabled = true }

[lint.rules]
shadowing = "allow"

[analyze]
language_mode = "nonstrict"
ignore = ["**/Generated/**"]
```

[evi.toml](config.md#formatting) lists the rest. `--!nonstrict` at the top of a file changes
the types of only that file.

`evi check` can skip a step:

```toml
[checks]
analyze = false
```

### With stylua.toml, selene.toml and .luaurc

Projects that have these files can keep them. evi then uses `stylua.toml` and
`selene.toml` instead of the settings in `evi.toml`, and a `.luaurc` on top of them.

To move them into `evi.toml`, put what is in `stylua.toml` under `[fmt]`, and what is in
`selene.toml` under `[lint]`, so that `[rules]` becomes `[lint.rules]`. What is in
`.luaurc` goes under `[analyze]`, where `languageMode` is
[`language_mode`](config.md#types). Then delete the files.

Keep them if something other than evi reads them too, such as another editor extension
or a program that you set as `bin`.
