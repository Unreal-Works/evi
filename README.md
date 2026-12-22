<p align="center">
  <img src="assets/evi.svg" alt="evi icon" width="160" height="160" />
</p>

<h1 align="center">evi</h1>

<p align="center">
  All-in-one Roblox toolchain.
</p>

## Setup

[mise](https://mise.jdx.dev/) is recommended to install evi:

```toml
[tools]
"github:Unreal-Works/evi" = "latest"
"github:rustudio-org/rustudio" = "latest" # recommended for headless testing
```

```sh
mise install
```

Until the first release, [build it yourself](docs/src/install.md#build-it-yourself).

Then start a game and open it in Studio:

```sh
evi init
evi dev --open
```

`evi` lists the other commands.

## Docs

The [docs](docs/src/SUMMARY.md) cover each command, [editor setup](docs/src/editor.md),
[testing](docs/src/test.md), and [every setting](docs/src/config.md) in `evi.toml`.
`mise run docs` opens them in your browser.

## License

Licensed under the [Mozilla Public License Version 2.0](LICENSE).

evi bundles Jest Roblox (MIT, [notices](vendor/jest-roblox/LICENSES)), and its
coverage is ported from [jest-roblox-cli](https://github.com/christopher-buss/jest-roblox-cli)
(MIT, [notice](src/testing/coverage/LICENSE-jest-roblox-cli)). `evi rbx` is based on
[rblxsync](https://github.com/dig1t/rblxsync) (MIT, [notice](licenses/rblxsync.txt)).
