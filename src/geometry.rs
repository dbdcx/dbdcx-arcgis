//! Geometries as WKT, from GeoJSON.

use std::fmt::Write;

use serde_json::Value;

/// The WKT of a GeoJSON geometry; None for null, for one without coordinates and for what is no geometry.
pub fn from_geojson(geometry: &Value) -> Option<String> {
    if let Some(parts) = geometry["geometries"].as_array() {
        let parts: Vec<_> = parts.iter().filter_map(from_geojson).collect();
        return (!parts.is_empty()).then(|| format!("GEOMETRYCOLLECTION ({})", parts.join(", ")));
    }
    let kind = geometry["type"].as_str()?.to_ascii_uppercase();
    let coordinates = &geometry["coordinates"];
    let mut position = coordinates;
    while position[0].is_array() {
        position = &position[0];
    }
    // The first position says how many coordinates all have
    let dimensions = position.as_array()?.len().min(3);
    let mut wkt = String::new();
    write_coordinates(coordinates, dimensions, &mut wkt)?;
    let z = if dimensions > 2 { " Z" } else { "" };
    Some(match kind.as_str() {
        "POINT" => format!("{kind}{z} ({wkt})"),
        "LINESTRING" | "POLYGON" | "MULTIPOINT" | "MULTILINESTRING" | "MULTIPOLYGON" => format!("{kind}{z} {wkt}"),
        _ => return None,
    })
}

/// Writes a position, `1 2`, or a list of them or of lists, in parentheses. None if there is anything else.
fn write_coordinates(coordinates: &Value, dimensions: usize, wkt: &mut String) -> Option<()> {
    let items = coordinates.as_array()?;
    if items.first()?.is_array() {
        for (index, item) in items.iter().enumerate() {
            wkt.push_str(if index == 0 { "(" } else { ", " });
            write_coordinates(item, dimensions, wkt)?;
        }
        wkt.push(')');
        return Some(());
    }
    if dimensions < 2 {
        return None;
    }
    for (index, number) in items.get(..dimensions)?.iter().enumerate() {
        let separator = if index == 0 { "" } else { " " };
        write!(wkt, "{separator}{}", number.as_number()?).ok()?;
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geojson_becomes_wkt() {
        for (json, wkt) in [
            (r#"{"type":"Point","coordinates":[1.5,-2]}"#, Some("POINT (1.5 -2)")),
            (
                r#"{"type":"Point","coordinates":[1, 2, 7.25, 9]}"#,
                Some("POINT Z (1 2 7.25)"),
            ),
            (
                r#"{"type":"LineString","coordinates":[ [1,2] , [3,4] ]}"#,
                Some("LINESTRING (1 2, 3 4)"),
            ),
            (
                r#"{"type":"MultiPolygon","coordinates":[[[[0,0],[1,0],[1,1],[0,0]]],[[[5,5],[6,5],[6,6],[5,5]]]]}"#,
                Some("MULTIPOLYGON (((0 0, 1 0, 1 1, 0 0)), ((5 5, 6 5, 6 6, 5 5)))"),
            ),
            (
                r#"{"type":"GeometryCollection","geometries":[{"type":"Point","coordinates":[1,2]}]}"#,
                Some("GEOMETRYCOLLECTION (POINT (1 2))"),
            ),
            (r#"{"type":"Polygon","coordinates":[]}"#, None),
            (r#"{"type":"Point","coordinates":["a",2]}"#, None),
            (r#"{"type":"Point","coordinates":[1]}"#, None),
            ("null", None),
        ] {
            let geometry = serde_json::from_str(json).unwrap();
            assert_eq!(from_geojson(&geometry).as_deref(), wkt, "{json}");
        }
    }
}
