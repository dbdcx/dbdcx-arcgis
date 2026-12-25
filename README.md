<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="logo/banner-dark-theme.svg">
    <img src="logo/banner-light-theme.svg" alt="dbdcx" width="180">
  </picture>
</p>
<p align="center"><strong>ArcGIS</strong></p>

---

A [dbdcx](https://github.com/dbdcx/dbdc-extension-sdk) extension. The features of any layer of an ArcGIS FeatureServer
or MapServer. The fields of the layer are the columns. [More](docs/arcgis.md).

```sql
SELECT "NAME", "STUSAB", geometry::geography
FROM read_arcgis(
  'https://tigerweb.geo.census.gov/arcgis/rest/services/TIGERweb/State_County/MapServer/0',
  max_features => 5
)
```

```sh
bazel build //:arcgis   # bazel-bin/arcgis.wasm
bazel test //...
```

`dbdcx.yaml` declares the extension. A tag `v<version>` publishes a signed release, with the workflow of the SDK.
