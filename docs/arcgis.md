# arcgis

A [dbdcx](https://github.com/dbdcx/dbdc-extension-sdk) extension that reads the features of any layer of an ArcGIS
FeatureServer or MapServer. It is a port of `opendata_arcgis` of the DuckDB extension
[opendata](https://github.com/am2222/duckdb-opendata).

```sql
SELECT "NAME", "STUSAB", geometry::geography
FROM read_arcgis(
  'https://tigerweb.geo.census.gov/arcgis/rest/services/TIGERweb/State_County/MapServer/0',
  max_features => 5
)
```

## Arguments

`read_arcgis(url, bbox, where, max_features)`. All but the first can be left out or NULL. `where` is a word of SQL and needs
quotes: `"where" => @TX@`.

| Argument | Type | |
| --- | --- | --- |
| `url` | varchar | The URL of a layer, `…/FeatureServer/0` or `…/MapServer/0`, or of a service with a single layer |
| `bbox` | double[] | `ARRAY[west, south, east, north]` in degrees. By default everything |
| `where` | varchar | An ArcGIS WHERE clause on the fields |
| `max_features` | bigint | The most features to return. By default all |

The columns are the fields of the layer and `geometry`, WKT that SQL casts: `geometry::geography`. Dates are timestamps with time zone.

## Access

The host has to grant the function the origin of the server. In a browser, the server also has to allow requests from
other origins (CORS).

## How it reads

Planning reads the description of the layer. Execution asks for pages of GeoJSON, by offset, first for one page, then for 2
and 4 at a time, until a page is not full and the server does not say that there is more. Servers that cannot skip features
are asked for the ids of all features first, then for ranges of them. Features are parsed a few MB at a time.

Requests are sent up to 3 times if they fail or the server answers 500, 502, 503 or 504. Events for the log of the host are
`read`, with the `rows`, and `retry`, with the `url` and the `status`.

## Build and test

`bazel build //:arcgis` builds `bazel-bin/arcgis.wasm`. `bazel test //...` runs the tests, rustfmt and clippy:

- `unit_test` tests the parts of the reader.
- `read_test` runs the compiled extension with `dbdcx-driver` against a fake ArcGIS server (`tests/fake.rs`).
- `hyper_test_chromium`, `browser_test_chromium`, `browser_test_firefox` and `browser_test_webkit` read the fake server over
  HTTP, in Hyper and on the browser test host of the SDK. It has another origin than the page and refuses preflights.

### How this repository uses the SDK

The SDK is the Bazel module `dbdcx`, pinned to a commit in `MODULE.bazel`. It brings the rule `dbdcx_rust`, the crate
`dbdcx` with its Arrow crates, the test hosts and the lint tests. Bazel reads some things only from the root module, so
this repository repeats them and has to update them with the pin:

- the Rust toolchain (`MODULE.bazel`)
- `.bazelversion`, and the flags of `.bazelrc`, e.g. for the isolated crates of the SDK
- the SDK workflow commit in `.github/workflows/build.yml` and `.github/workflows/release.yml`

To change the SDK and the extension together, point Bazel to a local checkout in `.bazelrc.user`, which git ignores:

```
common --override_module=dbdcx=/absolute/path/to/dbdc-extension-sdk
```

Afterwards push the SDK, update `commit` in `MODULE.bazel` and in both workflows, and test without the override.

## License

The function is from [duckdb-opendata](https://github.com/am2222/duckdb-opendata), which is under the
[MIT license](../LICENSE-duckdb-opendata).
