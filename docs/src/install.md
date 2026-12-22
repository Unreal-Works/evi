# Install evi

[mise](https://mise.jdx.dev/) is the recommended way. Add evi to the `mise.toml` of
your project, so that everyone who works on it gets the same version:

```toml
[tools]
"github:Unreal-Works/evi" = "latest"
"github:rustudio-org/rustudio" = "latest" # recommended for headless testing
```

```sh
mise install
evi
```

`evi` alone lists the commands. `evi help <command>` explains one.

This needs a release of evi on GitHub. Until there is one, build it yourself.

## Build it yourself

You need [Rust](https://rustup.rs/), CMake, and a C++ compiler for the Luau language
server.

```sh
git clone --recursive https://github.com/Unreal-Works/evi
cd evi
cargo install --locked --path .
```

The first build takes a few minutes. If you cloned without `--recursive`, run
`git submodule update --init --recursive` first.

Next: [start a project](start.md).
