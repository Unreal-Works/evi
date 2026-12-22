# Bundled Jest Roblox

`jest-roblox.rbxm` is [Jest Roblox](https://github.com/Roblox/jest-roblox)
3.21.0 with its dependencies. evi embeds it and puts it into the places that
`evi test` builds.

The packages come from the `@rbxts-js` scope on npm, which republishes Roblox's
own. The Luau files of the Jest packages are byte for byte those of
Roblox/jest-roblox at df0268b. All packages are MIT licensed, see
[LICENSES](LICENSES).

## Updating

`package.json` pins every package and `jest.project.json` lays them out. Change
the versions, then run:

```sh
mise run bundle-jest
```

The result only depends on the pinned packages, so building it again without
changes gives the same file.
