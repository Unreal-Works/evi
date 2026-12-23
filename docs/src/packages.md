# Packages

evi installs packages from [Wally](https://wally.run/). They are listed in
`wally.toml`, which this makes:

```sh
evi tool wally init
```

```sh
evi add evaera/promise          # the latest version
evi add evaera/promise@4.0.0    # or this one and what is compatible with it
evi add --dev jsdotlua/jest     # only for development
evi remove promise
```

A package goes into `wally.toml` under its own name. `--name` picks another:

```sh
evi add evaera/promise --name Promise
```

## Install them

```sh
evi sync
```

`evi add` and `evi remove` already do this. Run it after you clone a project or pull
changes to `wally.toml`. The packages land in `Packages`, `ServerPackages` and
`DevPackages`. Map those that you use in the project file:

```json
"ReplicatedStorage": {
  "Packages": {
    "$path": "Packages"
  }
}
```

`evi build` and `evi rbx publish` leave `DevPackages` out of the game. See
[Leave out development files](start.md#leave-out-development-files).

## Their types

After `evi sync`, each installed package is available as an alias under its own name and
exports its types to your code:

```luau
local Vide = require("@Vide")

local count: Vide.Source<number> = Vide.source(0)
```

You don't need wally-package-types. evi says so when it can't read all the types of a
package. The package itself still works then.

A generic type can have a default, such as `Item<T = Options>`. If `Options` isn't
exported, the default is lost and `Item` always needs its type in the `<>`.

`evi tool wally install` is plain Wally and leaves the types out.

## Update them

`wally.lock` holds the exact versions. Commit it.

```sh
evi lock -U                  # newest allowed version of everything
evi lock -P evaera/promise   # of one package
evi sync                     # install what changed
```

`evi sync --locked` fails when `wally.lock` doesn't match `wally.toml`, which is what
you want in [CI](ci.md). `evi lock --check` only checks and installs nothing.
