//! `read_arcgis(url, bbox, where, max_features)`: the features of any layer of an ArcGIS FeatureServer or MapServer.
//!
//! Planning reads the fields of the layer. Execution reads pages of GeoJSON, by offset or, from servers that cannot do
//! that, by ranges of the ids of the features. No page asks for more than the server returns, so no feature is missing.

use dbdcx::Error;
use dbdcx::arrow_array::Array;
use dbdcx::arrow_array::cast::AsArray;
use dbdcx::arrow_array::types::Float64Type;
use dbdcx::arrow_buffer::Buffer;
use dbdcx::functions::{Description, Function, HostContext, Metadata, RunContext, Unit, Work, Worker};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::features;
use crate::http::{self, Url};
use crate::pages::{Pages, Requests};
use crate::value::{self, Column, Type};

/// What the execution needs.
#[derive(Deserialize, Serialize)]
struct Plan {
    layer: String,
    filter: String,
    /// Set by the execution, because SQL computes arrays after planning
    bbox: Option<String>,
    columns: Vec<Column>,
    /// The field with the ids of the features
    id: String,
    page: u64,
    /// Whether the server can skip features
    offsets: bool,
    limit: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[derive(Default)]
struct Layer {
    capabilities: Option<String>,
    geometry_type: Option<String>,
    max_record_count: Option<u64>,
    object_id_field: Option<String>,
    fields: Option<Vec<LayerField>>,
    advanced_query_capabilities: Option<AdvancedCapabilities>,
}

#[derive(Deserialize)]
struct LayerField {
    name: String,
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct AdvancedCapabilities {
    supports_pagination: bool,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Service {
    layers: Vec<ServiceLayer>,
    tables: Vec<ServiceLayer>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServiceLayer {
    id: u64,
    #[serde(default)]
    name: String,
    /// Old servers leave it out
    #[serde(rename = "type")]
    kind: Option<String>,
    /// Those of a group, which has no features itself
    sub_layer_ids: Option<Vec<u64>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Ids {
    object_ids: Option<Vec<i64>>,
}

/// Reads a JSON document. ArcGIS answers errors with the status 200 and an `error`.
async fn get<T: DeserializeOwned>(host: HostContext, url: &str) -> Result<T, Error> {
    let body = http::get(host, url).await?;
    let unexpected = |_| Error::new(format!("{url} is no ArcGIS REST URL: {}", http::excerpt(&body)));
    let value: Value = serde_json::from_slice(&body).map_err(unexpected)?;
    if let Some(error) = value.get("error") {
        // The reason is in the message, or in the details if that is empty
        let details = error["details"].as_array().into_iter().flatten();
        let texts = std::iter::once(&error["message"])
            .chain(details)
            .filter_map(Value::as_str);
        let text = texts.filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" ");
        return Err(Error::new(format!(
            "{url} answered the error {}: {text}",
            error["code"]
        )));
    }
    serde_json::from_value(value).map_err(unexpected)
}

/// The URL of a layer: `.../FeatureServer/0`. That of a service is one if the service has a single layer.
async fn layer_url(host: HostContext, url: &str) -> Result<String, Error> {
    let url = url.split(['?', '#']).next().unwrap_or_default().trim_end_matches('/');
    let url = url.strip_suffix("/query").unwrap_or(url);
    let last = url.rsplit('/').next().unwrap_or_default();
    if !last.is_empty() && last.bytes().all(|byte| byte.is_ascii_digit()) {
        return Ok(url.into());
    }
    if !["featureserver", "mapserver"].contains(&last.to_ascii_lowercase().as_str()) {
        return Err(Error::new(format!(
            "{url} is no ArcGIS layer: expected a URL that ends in /FeatureServer/<layer> or /MapServer/<layer>"
        )));
    }
    let service: Service = get(host, &format!("{url}?f=json")).await?;
    let has_features = |layer: &ServiceLayer| {
        layer.sub_layer_ids.is_none() && matches!(layer.kind.as_deref(), None | Some("Feature Layer" | "Table"))
    };
    let layers: Vec<_> = service
        .layers
        .into_iter()
        .chain(service.tables)
        .filter(has_features)
        .collect();
    if let [layer] = &layers[..] {
        return Ok(format!("{url}/{}", layer.id));
    }
    let list: String = layers
        .iter()
        .map(|layer| format!("\n  {url}/{} ({})", layer.id, layer.name))
        .collect();
    Err(Error::new(format!(
        "{url} has {} layers, use the URL of one{list}",
        layers.len()
    )))
}

/// The type of the column of a field; None if it has no value in GeoJSON.
fn field_type(kind: &str) -> Option<Type> {
    Some(match kind.strip_prefix("esriFieldType")? {
        "OID" | "BigInteger" => Type::BigInt,
        "Integer" | "SmallInteger" => Type::Integer,
        "Double" | "Single" => Type::Double,
        "Date" => Type::Timestamp,
        "DateOnly" => Type::Date,
        "String" | "GUID" | "GlobalID" | "TimeOnly" | "TimestampOffset" => Type::Varchar,
        _ => return None,
    })
}

impl Plan {
    async fn new(metadata: &Metadata, host: HostContext) -> Result<Self, Error> {
        let text = |position| Ok::<_, Error>(metadata.optional_string_argument(position)?.filter(|t| !t.is_empty()));
        let url = metadata.string_argument(0)?;
        let limit = metadata.optional_integer_argument(3)?.map(u64::try_from).transpose();
        let limit = limit.map_err(|_| "max_features must be >= 0")?;
        let layer = layer_url(host, &url).await?;
        let description: Layer = get(host, &format!("{layer}?f=json")).await?;
        let capabilities = description.capabilities.unwrap_or_default();
        if !capabilities.is_empty() && !capabilities.contains("Query") {
            return Err(Error::new(format!(
                "{layer} cannot be queried, only {capabilities}: it is probably a picture of a map"
            )));
        }

        let fields = description.fields.unwrap_or_default();
        let id = description.object_id_field.filter(|id| !id.is_empty());
        let id = id.or_else(|| {
            fields
                .iter()
                .find(|field| field.kind == "esriFieldTypeOID")
                .map(|f| f.name.clone())
        });
        let id = id.ok_or_else(|| Error::new(format!("{layer} has no field with ids, so it has no pages")))?;
        let column = |field: LayerField| Some((field.name, field_type(&field.kind)?));
        let mut columns: Vec<_> = fields.into_iter().filter_map(column).collect();
        let geometry = description.geometry_type.filter(|geometry| !geometry.is_empty());
        if geometry.is_some() {
            columns.retain(|(name, _)| !name.eq_ignore_ascii_case("geometry"));
            columns.push(("geometry".into(), Type::Geometry));
        }
        // Fewer features of a kind with many points, so that a response has a few MB
        let page = match geometry.as_deref() {
            Some("esriGeometryPolygon") => 500,
            Some("esriGeometryPolyline") => 1000,
            _ => 2000,
        };
        Ok(Self {
            layer,
            filter: text(2)?.unwrap_or_else(|| "1=1".into()),
            bbox: None,
            columns,
            id,
            page: page.min(description.max_record_count.filter(|count| *count > 0).unwrap_or(page)),
            offsets: description
                .advanced_query_capabilities
                .unwrap_or_default()
                .supports_pagination,
            limit,
        })
    }

    fn query(&self, filter: &str) -> Url {
        let url = Url::new(format!("{}/query", self.layer)).with("where", filter);
        match &self.bbox {
            Some(bbox) => url
                .with("geometry", bbox)
                .with("geometryType", "esriGeometryEnvelope")
                .with("spatialRel", "esriSpatialRelIntersects")
                .with("inSR", 4326),
            None => url,
        }
    }

    fn features(&self, filter: &str) -> Url {
        self.query(filter)
            .with("outFields", "*")
            .with("outSR", 4326)
            .with("f", "geojson")
    }

    async fn requests(&self, host: HostContext) -> Result<Requests, Error> {
        let (id, limit) = (&self.id, self.limit.unwrap_or(u64::MAX));
        if self.offsets {
            let size = self.page.min(limit).max(1);
            let url = self.features(&self.filter).with("orderByFields", id);
            return Ok(Requests::Paged(url.with("resultRecordCount", size), size));
        }
        let ids: Ids = get(
            host,
            &self.query(&self.filter).with("returnIdsOnly", true).with("f", "json").0,
        )
        .await?;
        let mut ids = ids.object_ids.unwrap_or_default();
        ids.sort_unstable();
        ids.truncate(limit.try_into().unwrap_or(usize::MAX));
        let range = |ids: &[i64]| {
            let (first, last) = (ids[0], ids[ids.len() - 1]);
            self.features(&format!("({}) AND {id} >= {first} AND {id} <= {last}", self.filter))
        };
        let urls: Vec<_> = ids.chunks(self.page as usize).map(range).collect();
        Ok(Requests::List(urls.into_iter()))
    }
}

/// `west,south,east,north` of a bbox in degrees.
fn envelope(bbox: &[Option<f64>]) -> Result<String, Error> {
    match bbox {
        [Some(west), Some(south), Some(east), Some(north)] if west < east && south < north => {
            Ok(format!("{west},{south},{east},{north}"))
        }
        _ => Err(Error::new(
            "bbox must be ARRAY[west, south, east, north] in degrees, west < east and south < north",
        )),
    }
}

/// The argument `bbox`; None if it is NULL.
fn bbox(metadata: &Metadata) -> Result<Option<String>, Error> {
    let argument = metadata.constant_argument(1)?;
    if argument.is_null(0) {
        return Ok(None);
    }
    let numbers = argument.as_list::<i32>().value(0);
    envelope(&numbers.as_primitive::<Float64Type>().iter().collect::<Vec<_>>()).map(Some)
}

pub struct ReadArcgis;

impl Function for ReadArcgis {
    async fn describe_call(metadata: &Metadata, cx: &HostContext) -> Result<Description, Error> {
        let plan = Plan::new(metadata, *cx).await?;
        Ok(Description {
            plan_data: Some(serde_json::to_vec(&plan).map_err(|e| Error::new(e.to_string()))?),
            progress: Unit::Rows,
            ..Description::from_schema(&value::schema(&plan.columns))?
        })
    }

    async fn run(metadata: &Metadata, cx: &mut RunContext) -> Result<(), Error> {
        let plan = metadata.plan_data().ok_or("the call was not planned")?;
        let mut plan: Plan = serde_json::from_slice(plan).map_err(|e| Error::new(e.to_string()))?;
        plan.bbox = bbox(metadata)?;
        let plan = serde_json::to_vec(&plan).map_err(|e| Error::new(e.to_string()))?;
        cx.yield_work(Work::new(read).constant_state(plan).produces_output())
            .await?;
        Ok(())
    }
}

async fn read(plan: &Buffer, worker: &mut Worker) -> Result<Vec<u8>, Error> {
    let plan: Plan = serde_json::from_slice(plan).map_err(|e| Error::new(e.to_string()))?;
    let pages = Pages::new(worker.host(), plan.requests(worker.host()).await?);
    let limit = plan.limit.and_then(|limit| limit.try_into().ok()).unwrap_or(usize::MAX);
    features::read(&plan.columns, pages, limit, worker).await?;
    Ok(Vec::new())
}
