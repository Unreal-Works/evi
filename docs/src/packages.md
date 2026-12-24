# Packages

evi installs packages from [Wally](https://wally.run/) and from
[Git repositories](#from-a-git-repository). They are listed in `wally.toml`, which this
makes:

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

## From a Git repository

A package doesn't have to be on Wally:

```sh
evi add https://github.com/owner/thing                          # the default branch
evi add https://github.com/owner/thing --rev v1.2.0             # a tag, branch or commit
evi add https://github.com/owner/tools --path packages/signal   # one folder of it
evi remove https://github.com/owner/thing                       # or remove thing
```

They have their own sections in `wally.toml`: `git-dependencies`, `git-dev-dependencies`
and `git-server-dependencies`.

```toml
[git-dependencies]
thing = { git = "https://github.com/owner/thing", rev = "v1.2.0" }
signal = { git = "https://github.com/owner/tools", path = "packages/signal" }
```

- With a `wally.toml` in the repository, evi also installs the Wally packages it needs.
  Without one, it needs a `default.project.json` or an `init.luau`, and has to work on its
  own.
- When another package needs a version of the same package from Wally, it gets the one from
  Git if that version fits.
- Submodules are left out, and nothing is built. A package written in TypeScript doesn't
  work.
- A package that needs others from Git itself doesn't work yet.
- For a private repository, evi uses your Git credential helper, or your SSH agent for a
  URL such as `git@github.com:owner/thing.git`.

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

`evi tool wally install` is plain Wally. It leaves the types out, and removes the packages
from Git.

## Update them

`wally.lock` holds the exact versions, and [`evi.lock`](rbx.md#evilock) the commits of
packages from Git. Commit both. A branch stays at its commit until you update it.

```sh
evi lock -U                  # newest allowed version of everything
evi lock -P evaera/promise   # of one package, or the URL of a repository
evi sync                     # install what changed
```

`evi sync --locked` fails when a lockfile doesn't match `wally.toml`, which is what you
want in [CI](ci.md). `evi lock --check` only checks and installs nothing.
