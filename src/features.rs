//! Reads the features of a layer of an ArcGIS server, whose query returns pages of GeoJSON.

use dbdcx::Error;
use dbdcx::functions::Worker;
use dbdcx::runtime::logging::Level;
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};

use crate::http::{self, log};
use crate::pages::Pages;
use crate::value::{self, Column};

/// The text of the records per output, which must not exceed 16 MiB. As Arrow they are not larger.
const PART_BYTES: usize = 4 * 1024 * 1024;

/// A page, with the texts of its features.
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

/// The features of a page, and whether there are more.
fn parse_page(body: &[u8]) -> Result<(Vec<&RawValue>, bool), Error> {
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

/// Splits features into parts whose rows fit into an output. They are parsed part by part, because values take several
/// times the memory of their text.
fn parts<'a>(features: &'a [&'a RawValue]) -> impl Iterator<Item = &'a [&'a RawValue]> {
    let mut bytes = 0;
    features.chunk_by(move |feature, _| {
        bytes += feature.get().len();
        let fits = bytes < PART_BYTES;
        if !fits {
            bytes = 0;
        }
        fits
    })
}

/// The values of a part.
fn parse(part: &[&RawValue]) -> Result<Vec<Value>, Error> {
    let values = part.iter().map(|feature| serde_json::from_str(feature.get()));
    values.collect::<Result<_, _>>().map_err(|e| Error::new(e.to_string()))
}

/// Emits the features of the pages, at most `limit`.
pub async fn read(columns: &[Column], mut pages: Pages, limit: usize, worker: &mut Worker) -> Result<(), Error> {
    let mut rows = 0;
    while rows < limit
        && let Some(body) = pages.next().await?
    {
        let (mut features, more) = parse_page(&body)?;
        pages.count(features.len() as u64, more);
        features.truncate(limit - rows);
        rows += features.len();
        for part in parts(&features) {
            worker.yield_rows(&value::rows(&parse(part)?, columns)?).await?;
            worker.progress(part.len() as u64);
        }
    }
    log(Level::Trace, "read", json!({"rows": rows}));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_say_whether_there_are_more() {
        let page = |body: &str| parse_page(body.as_bytes()).map(|(features, more)| (features.len(), more));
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
    fn parts_have_a_few_megabytes() {
        let json = format!("\"{}\"", "x".repeat(PART_BYTES / 2));
        let feature: &RawValue = serde_json::from_str(&json).unwrap();
        let sizes = |count: usize| parts(&vec![feature; count]).map(<[_]>::len).collect::<Vec<_>>();
        assert!(sizes(0).is_empty());
        assert_eq!(sizes(5), [2, 2, 1]);
    }
}
