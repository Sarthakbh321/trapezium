# Fixture registry

Small, made-up packages that `trapezium-testkit` serves from a local registry
(`FixtureRegistry`), so package-install tests never touch the network.

- `npm/<name>/<version>/`: the files of an npm package. They are packed into
  `package/…` inside a gzipped tarball. `package.json` must match the directory.
- `pypi/<project>/<version>/`: `fixture.json` (name, version, summary,
  requires_python, requires_dist, and an optional wheel `tag`, default `py3-none-any`) and `src/`
  (the wheel contents). Packed into a wheel with generated `.dist-info` metadata.
- `registry.lock.json`: **generated** by `cargo xtask gen`. It pins the SHA-256
  of every packed artifact. Packing is deterministic (fixed timestamps, modes and
  ordering), so the pins are identical on every OS. The registry refuses to start
  if they don't match.

| Package | Exercises |
| --- | --- |
| npm `fixture-pad` 1.0.0, 1.1.0 | Version resolution, `latest` dist-tag |
| npm `@fixture/greet` 1.0.0 | Scoped names, dependencies |
| npm `fixture-postinstall` 1.0.0 | Install scripts must never run |
| npm `fixture-cli` 1.0.0 | Commands (`bin`): `node_modules/.bin` shims, unsafe bin names and targets skipped |
| npm `fixture-native-cli` 1.0.0 | `optionalDependencies`: the platform's binary package installed, another platform's and an unpublished one left out |
| npm `@fixture/native-linux-x64`, `@fixture/native-darwin-arm64` 1.0.0 | `os` / `cpu` fields; a native executable's first bytes in `bin/tool` |
| PyPI `fixture-pad` 1.0.0 | Wheels, PEP 503/691 index |
| PyPI `fixture-greet` 0.1.0 | `Requires-Dist` dependencies |
| PyPI `fixture-native` 1.0.0 | Only a native wheel: `no_compatible_wheel` |
| PyPI `fixture-plot` 1.0.0, 2.0.0 | 2.0.0 needs `fixture-native>=3`: with a Pyodide lock that has 2.0.0, the resolver falls back to 1.0.0 |

To add a package, add its directory and run `cargo xtask gen`.
