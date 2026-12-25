//! Geometries as WKT, from GeoJSON.

use serde::Deserialize;
use serde_json::value::RawValue;

#[derive(Deserialize)]
struct GeoJson<'a> {
    #[serde(rename = "type")]
    kind: String,
    #[serde(borrow)]
    coordinates: Option<&'a RawValue>,
    #[serde(borrow)]
    geometries: Option<Vec<&'a RawValue>>,
}

/// The WKT of a GeoJSON geometry; None for null, for one without coordinates and for what is no geometry.
pub fn from_geojson(json: &str) -> Option<String> {
    let geometry: GeoJson = serde_json::from_str(json).ok()?;
    if let Some(geometries) = geometry.geometries {
        let geometries: Vec<_> = geometries.iter().filter_map(|part| from_geojson(part.get())).collect();
        return (!geometries.is_empty()).then(|| format!("GEOMETRYCOLLECTION ({})", geometries.join(", ")));
    }
    let coordinates = geometry.coordinates?.get();
    let mut wkt = String::with_capacity(coordinates.len() + 24);
    let dimensions = write_coordinates(coordinates, &mut wkt)?;
    let kind = geometry.kind.to_ascii_uppercase();
    let z = if dimensions > 2 { " Z" } else { "" };
    Some(match kind.as_str() {
        "POINT" => format!("{kind}{z} ({wkt})"),
        "LINESTRING" | "POLYGON" | "MULTIPOINT" | "MULTILINESTRING" | "MULTIPOLYGON" => format!("{kind}{z} {wkt}"),
        _ => return None,
    })
}

/// Rewrites nested arrays of coordinates: the innermost ones are positions, `1 2`, the others are in parentheses.
/// Returns how many coordinates the first position has, at most 3. None without any or with other values than numbers.
/// The input is valid JSON, and a polygon can have megabytes, so this does not parse it into arrays.
fn write_coordinates(json: &str, wkt: &mut String) -> Option<usize> {
    let mut dimensions = None;
    let mut rest = json;
    while let Some(first) = rest.chars().next() {
        let tail = rest[first.len_utf8()..].trim_ascii_start();
        rest = match first {
            '[' if tail.starts_with(['-', '0', '1', '2', '3', '4', '5', '6', '7', '8', '9']) => {
                let (position, tail) = tail.split_once(']')?;
                let numbers: Vec<_> = position.split(',').map(str::trim).collect();
                let dimensions = *dimensions.get_or_insert(numbers.len().min(3));
                if dimensions < 2 || numbers.len() < dimensions || numbers.iter().any(|n| n.parse::<f64>().is_err()) {
                    return None;
                }
                wkt.push_str(&numbers[..dimensions].join(" "));
                tail
            }
            '[' if tail.starts_with(']') => return None,
            '[' => {
                wkt.push('(');
                tail
            }
            ']' => {
                wkt.push(')');
                tail
            }
            ',' => {
                wkt.push_str(", ");
                tail
            }
            _ if first.is_ascii_whitespace() => tail,
            _ => return None,
        };
    }
    dimensions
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
            assert_eq!(from_geojson(json).as_deref(), wkt, "{json}");
        }
    }
}
