//! ArcGIS: `read_arcgis` (arcgis.rs) reads the features of any layer of an ArcGIS server.
//!
//! A port of `opendata_arcgis` of the DuckDB extension opendata (https://github.com/am2222/duckdb-opendata), MIT license,
//! Copyright 2026 The duckdb-opendata contributors.

mod arcgis;
mod features;
mod geometry;
mod http;
mod pages;
mod value;

dbdcx::export! {
    table "read_arcgis" => arcgis::ReadArcgis,
}
