//! A fake of an ArcGIS server, like the ones that the extension reads. Its layers have points: feature `i`, from 1, is
//! named `feature i` and is at (i, 10).
//!
//! | Layer of /rest/services/Fake/FeatureServer | |
//! | --- | --- |
//! | 0, Points | `FEATURES` features in pages of at most `PAGE` |
//! | 1, Old | `OLD_FEATURES` features with gaps in their ids, from a server that cannot skip features |
//! | 2, Tiles | A picture, which cannot be queried |
//! | 3, Group | A group of layers |

#![allow(dead_code)]

use serde_json::{Value, json};

pub const SERVICE: &str = "/rest/services/Fake/FeatureServer";
pub const FEATURES: u64 = 2500;
pub const OLD_FEATURES: u64 = 1200;
/// The features that a server returns at most
pub const PAGE: u64 = 1000;

fn percent_decode(text: &str) -> String {
    let mut bytes = Vec::new();
    let mut rest = text.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        rest = tail;
        if byte == b'%' {
            let (hex, tail) = rest.split_at(2);
            bytes.push(u8::from_str_radix(std::str::from_utf8(hex).unwrap(), 16).unwrap());
            rest = tail;
        } else {
            bytes.push(byte);
        }
    }
    String::from_utf8(bytes).unwrap()
}

/// The parameters of a URL, decoded.
pub fn parameters(url: &str) -> Vec<(String, String)> {
    let query = url.split_once('?').map_or("", |(_, query)| query);
    let pairs = query.split('&').filter_map(|pair| pair.split_once('='));
    pairs
        .map(|(name, value)| (percent_decode(name), percent_decode(value)))
        .collect()
}

fn error(message: &str) -> Value {
    json!({"error": {"code": 400, "message": "", "details": [message]}})
}

fn layer(old: bool) -> Value {
    json!({
        "name": "Points",
        "capabilities": "Query,Extract",
        "geometryType": "esriGeometryPoint",
        "maxRecordCount": PAGE,
        "advancedQueryCapabilities": {"supportsPagination": !old},
        "fields": [
            {"name": "OBJECTID", "type": "esriFieldTypeOID"},
            {"name": "name", "type": "esriFieldTypeString"},
            {"name": "size", "type": "esriFieldTypeDouble"},
            {"name": "built", "type": "esriFieldTypeDate"},
            {"name": "SHAPE", "type": "esriFieldTypeGeometry"},
        ],
    })
}

fn query(url: &str, old: bool) -> Value {
    let parameters = parameters(url);
    let get = |name: &str| {
        parameters
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    };
    let number = |name: &str| get(name).map(|value| value.parse::<u64>().unwrap());
    // Ids with gaps on the old server
    let mut ids: Vec<u64> = if old {
        (1..=OLD_FEATURES).map(|i| i * 3).collect()
    } else {
        (1..=FEATURES).collect()
    };
    let filter = get("where").unwrap_or_default();
    if filter.contains("nonsense") {
        return error("'where' clause is invalid.");
    }
    // The filter of a range of ids, and `OBJECTID <= n`
    for condition in filter.split(" AND ") {
        let condition = condition.trim_matches(['(', ')']);
        if let Some(first) = condition.strip_prefix("OBJECTID >= ") {
            ids.retain(|id| *id >= first.parse().unwrap());
        } else if let Some(last) = condition.strip_prefix("OBJECTID <= ") {
            ids.retain(|id| *id <= last.parse().unwrap());
        } else if condition != "1=1" {
            return error("unknown condition");
        }
    }
    if let Some(bbox) = get("geometry") {
        let bbox: Vec<f64> = bbox.split(',').map(|part| part.parse().unwrap()).collect();
        ids.retain(|id| (bbox[0]..=bbox[2]).contains(&(*id as f64)));
    }
    if get("returnIdsOnly") == Some("true") {
        return json!({"objectIdFieldName": "OBJECTID", "objectIds": ids});
    }
    if old && get("resultOffset").is_some() {
        return error("Pagination is not supported.");
    }
    let offset = number("resultOffset").unwrap_or(0) as usize;
    let count = number("resultRecordCount").unwrap_or(PAGE).min(PAGE) as usize;
    let rest = &ids[offset.min(ids.len())..];
    let features = rest.iter().take(count).map(|id| {
        json!({
            "type": "Feature",
            "id": id,
            "geometry": {"type": "Point", "coordinates": [id, 10]},
            "properties": {"OBJECTID": id, "name": format!("feature {id}"), "size": *id as f64 / 2.0, "built": 1000 * id},
        })
    });
    let features: Vec<_> = features.collect();
    json!({"type": "FeatureCollection", "exceededTransferLimit": rest.len() > count, "features": features})
}

/// The response to a request for a path of the server.
pub fn respond(path: &str) -> Value {
    let Some(rest) = path.strip_prefix(SERVICE) else {
        return error("Service not found");
    };
    match rest.split('?').next().unwrap_or_default() {
        "" => json!({"layers": [
            {"id": 0, "name": "Points", "type": "Feature Layer"},
            {"id": 1, "name": "Old", "type": "Feature Layer"},
            {"id": 3, "name": "Group", "type": "Group Layer", "subLayerIds": [0, 1]},
        ]}),
        "/0" => layer(false),
        "/1" => layer(true),
        "/2" => json!({"name": "Tiles", "capabilities": "Map,Tilemap"}),
        "/0/query" => query(rest, false),
        "/1/query" => query(rest, true),
        _ => error("Invalid URL"),
    }
}
