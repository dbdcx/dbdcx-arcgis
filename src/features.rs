//! Reads the features of a layer of an ArcGIS server, whose query returns pages of GeoJSON.

use std::collections::HashMap;

use dbdcx::Error;
use dbdcx::functions::Worker;
use dbdcx::runtime::logging::Level;
use serde::Deserialize;
use serde_json::json;
use serde_json::value::RawValue;

use crate::geometry;
use crate::http::{self, log};
use crate::pages::Pages;
use crate::value::{BatchBuilder, Cell, Column, Type};

/// A page. Its features are parsed one by one, so only their text is in memory.
#[derive(Deserialize)]
struct Page<'a> {
    #[serde(borrow)]
    features: Option<Vec<&'a RawValue>>,
    /// The status of an error is 200
    #[serde(borrow)]
    error: Option<&'a RawValue>,
    /// Whether there are more features. It is here or in the properties, depending on the version of the server
    #[serde(default, rename = "exceededTransferLimit")]
    more: bool,
    properties: Option<PageProperties>,
}

#[derive(Deserialize)]
struct PageProperties {
    #[serde(default, rename = "exceededTransferLimit")]
    more: bool,
}

#[derive(Deserialize)]
struct Feature<'a> {
    #[serde(borrow)]
    properties: Option<HashMap<String, &'a RawValue>>,
    #[serde(borrow)]
    geometry: Option<&'a RawValue>,
}

/// The features of a page, and whether there are more.
fn parse(body: &[u8]) -> Result<(Vec<&RawValue>, bool), Error> {
    let error = |problem| Error::new(format!("{problem}: {}", http::excerpt(body)));
    let page: Page = serde_json::from_slice(body).map_err(|_| error("the server did not answer GeoJSON"))?;
    if page.error.is_some() {
        return Err(error("the server answered an error"));
    }
    let features = page.features.ok_or_else(|| error("the server answered no features"))?;
    Ok((
        features,
        page.more || page.properties.is_some_and(|properties| properties.more),
    ))
}

/// The values of a feature, in the order of the columns.
fn cells<'a>(feature: &'a RawValue, columns: &[Column]) -> Result<Vec<Cell<'a>>, Error> {
    let feature: Feature = serde_json::from_str(feature.get()).map_err(|e| Error::new(e.to_string()))?;
    let properties = feature.properties.unwrap_or_default();
    let value = |(name, kind): &Column| {
        if *kind == Type::Geometry {
            return feature
                .geometry
                .and_then(|value| geometry::from_geojson(value.get()))
                .map(Into::into);
        }
        let name: &str = name;
        match properties.get(name)?.get() {
            "null" => None,
            text if text.starts_with('"') => serde_json::from_str::<String>(text).ok().map(Into::into),
            number => Some(number.into()),
        }
    };
    Ok(columns.iter().map(value).collect())
}

/// Emits the features of the pages, at most `limit`.
pub async fn read(columns: &[Column], mut pages: Pages, limit: usize, worker: &mut Worker) -> Result<(), Error> {
    let mut batch = BatchBuilder::new(columns);
    let mut rows = 0;
    while rows < limit
        && let Some(body) = pages.next().await?
    {
        let (mut features, more) = parse(&body)?;
        pages.count(features.len() as u64, more);
        features.truncate(limit - rows);
        rows += features.len();
        for feature in features {
            batch.add(cells(feature, columns)?);
            if batch.is_full() {
                batch.emit(worker).await?;
            }
        }
        batch.emit(worker).await?;
    }
    log(Level::Trace, "read", json!({"rows": rows}));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_say_whether_there_are_more() {
        let page = |body: &str| parse(body.as_bytes()).map(|(features, more)| (features.len(), more));
        assert_eq!(page(r#"{"features": [{}, {}]}"#).unwrap(), (2, false));
        assert_eq!(
            page(r#"{"features": [], "exceededTransferLimit": true}"#).unwrap(),
            (0, true)
        );
        let nested = r#"{"features": [], "properties": {"exceededTransferLimit": true}}"#;
        assert_eq!(page(nested).unwrap(), (0, true));
        for (body, expected) in [
            (
                r#"{"error": {"code": 400}}"#,
                r#"the server answered an error: {"error": {"code": 400}}"#,
            ),
            ("{}", "the server answered no features: {}"),
            ("<html>", "the server did not answer GeoJSON: <html>"),
        ] {
            assert_eq!(page(body).unwrap_err().0, expected);
        }
    }

    #[test]
    fn features_have_properties_and_a_geometry() {
        let json = r#"{"geometry": {"type": "Point", "coordinates": [1, 2]},
            "properties": {"a": "\u00e4", "b": 1.5, "c": null}}"#;
        let feature: &RawValue = serde_json::from_str(json).unwrap();
        let columns = [
            ("a", Type::Varchar),
            ("b", Type::Varchar),
            ("c", Type::Varchar),
            ("d", Type::Varchar),
            ("geometry", Type::Geometry),
        ];
        let columns = columns.map(|(name, kind)| (name.to_owned(), kind));
        let cells = cells(feature, &columns).unwrap();
        let expected = [Some("ä"), Some("1.5"), None, None, Some("POINT (1 2)")];
        assert_eq!(cells.iter().map(|cell| cell.as_deref()).collect::<Vec<_>>(), expected);
    }
}
