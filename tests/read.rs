//! `read_arcgis` through `dbdcx-driver`, against the fake ArcGIS server of tests/fake.rs.

mod fake;

use std::cell::RefCell;
use std::sync::{Arc, LazyLock};

use dbdcx::arrow_array::cast::AsArray;
use dbdcx::arrow_array::types::{Float64Type, Int64Type};
use dbdcx::arrow_array::{Array, ListArray, RecordBatch};
use dbdcx::arrow_schema::DataType;
use dbdcx_driver::{Argument, Call, Extension, Host, HttpRequest, HttpResponse, Kind, Output, Result};

static EXTENSION: LazyLock<Extension> = LazyLock::new(|| {
    let path = std::env::var_os("EXTENSION_WASM").expect("EXTENSION_WASM is set by bazel test");
    Extension::load_file(path).unwrap()
});

/// Answers requests with a function that also gets the number of the requests before. It keeps the requests.
struct Source<F> {
    answer: F,
    requests: RefCell<Vec<HttpRequest>>,
}

impl<F: Fn(&HttpRequest, usize) -> HttpResponse> Source<F> {
    fn new(answer: F) -> Self {
        Self {
            answer,
            requests: RefCell::default(),
        }
    }

    fn urls(&self) -> Vec<String> {
        self.requests
            .borrow()
            .iter()
            .map(|request| request.url.clone())
            .collect()
    }
}

impl<F: Fn(&HttpRequest, usize) -> HttpResponse> Host for Source<F> {
    fn http(&self, request: HttpRequest) -> Result<HttpResponse> {
        let count = self.requests.borrow().len();
        self.requests.borrow_mut().push(request.clone());
        Ok((self.answer)(&request, count))
    }
}

fn respond(status: u16, body: impl Into<Vec<u8>>) -> HttpResponse {
    HttpResponse {
        status,
        headers: Vec::new(),
        body: body.into(),
    }
}

fn text(text: &str) -> Argument {
    Argument::Text(text.into())
}

fn bbox(numbers: &[f64]) -> Argument {
    let numbers = numbers.iter().copied().map(Some);
    Argument::Constant(Arc::new(ListArray::from_iter_primitive::<Float64Type, _, _>([Some(
        numbers,
    )])))
}

fn run(function: &str, arguments: impl Into<Vec<Argument>>, host: &dyn Host) -> Result<Output> {
    let mut call = Call::new(Kind::Table, function);
    call.arguments = arguments.into();
    let output = EXTENSION.run(&call, host)?;
    assert_eq!(output.live_http_requests, 0, "every request was dropped");
    Ok(output)
}

fn error(function: &str, arguments: impl Into<Vec<Argument>>, host: &dyn Host) -> String {
    match run(function, arguments, host) {
        Ok(_) => panic!("{function} did not fail"),
        Err(error) => error.0,
    }
}

/// The values of a column as texts, `NULL` for NULL.
fn column(output: &Output, name: &str) -> Vec<String> {
    let values = |batch: RecordBatch| {
        let column = batch
            .column_by_name(name)
            .unwrap_or_else(|| panic!("a column {name}"))
            .clone();
        let value = move |row| match column.data_type() {
            _ if column.is_null(row) => "NULL".to_owned(),

            DataType::Int64 => column.as_primitive::<Int64Type>().value(row).to_string(),
            DataType::Utf8 => column.as_string::<i32>().value(row).to_owned(),
            other => panic!("the type {other}"),
        };
        (0..batch.num_rows()).map(value).collect::<Vec<_>>()
    };
    output.batches().unwrap().into_iter().flat_map(values).collect()
}

const SERVER: &str = "https://gis.example";

fn arcgis(request: &HttpRequest) -> HttpResponse {
    let path = request.url.strip_prefix(SERVER).expect("a request to the server");
    respond(200, fake::respond(path).to_string())
}

/// Runs `read_arcgis` for a layer.
fn read_layer(layer: &str, options: impl Into<Vec<Argument>>) -> (Result<Output>, usize) {
    let source = Source::new(|request, _| arcgis(request));
    let mut arguments = vec![text(&format!("{SERVER}{}{layer}", fake::SERVICE))];
    arguments.extend(options.into());
    let result = run("read_arcgis", arguments, &source);
    (result, source.urls().len())
}

#[test]
fn reads_any_layer() {
    for (layer, ids) in [
        ("/0", (1..=fake::FEATURES).collect::<Vec<_>>()),
        // Without offsets
        ("/1/query?f=json", (1..=fake::OLD_FEATURES).map(|i| i * 3).collect()),
    ] {
        let output = read_layer(layer, []).0.unwrap();
        assert_eq!(output.columns(), ["OBJECTID", "name", "size", "built", "geometry"]);
        let ids: Vec<_> = ids.iter().map(u64::to_string).collect();
        assert_eq!(column(&output, "OBJECTID"), ids, "{layer}");
        assert_eq!(column(&output, "name")[1], format!("feature {}", ids[1]));
        assert_eq!(column(&output, "geometry")[0], format!("POINT ({} 10)", ids[0]));
    }
}

#[test]
fn filters_and_limits_layers() {
    for layer in ["/0", "/1"] {
        let ids = |options: Vec<Argument>| column(&read_layer(layer, options).0.unwrap(), "OBJECTID");
        assert_eq!(ids(vec![bbox(&[2.5, 0.0, 6.5, 20.0])]).last().unwrap(), "6", "{layer}");
        assert_eq!(
            ids(vec![Argument::Null, text("OBJECTID <= 9")]).last().unwrap(),
            "9",
            "{layer}"
        );
        assert_eq!(
            ids(vec![Argument::Null, Argument::Null, Argument::Integer(7)]).len(),
            7,
            "{layer}"
        );
        assert_eq!(
            ids(vec![Argument::Null, Argument::Null, Argument::Integer(1100)]).len(),
            1100,
            "{layer}"
        );
        assert_eq!(
            ids(vec![Argument::Null, Argument::Null, Argument::Integer(0)]).len(),
            0,
            "{layer}"
        );
    }
    // The layer and one page
    assert_eq!(
        read_layer("/0", [Argument::Null, Argument::Null, Argument::Integer(7)]).1,
        2
    );
}

#[test]
fn explains_what_is_no_layer() {
    for (layer, options, expected) in [
        ("", vec![], "has 2 layers, use the URL of one"),
        ("/2", vec![], "cannot be queried"),
        ("/9", vec![], "answered the error 400: Invalid URL"),
        (
            "/0",
            vec![Argument::Null, text("nonsense")],
            "'where' clause is invalid.",
        ),
        ("/0", vec![bbox(&[1.0])], "bbox must be"),
        (
            "/0",
            vec![Argument::Null, Argument::Null, Argument::Integer(-1)],
            "max_features must be >= 0",
        ),
    ] {
        let message = read_layer(layer, options).0.map(drop).unwrap_err().0;
        assert!(message.contains(expected), "{message}");
    }
    let message = error("read_arcgis", [text("https://gis.example/data.json")], &());
    assert!(message.contains("is no ArcGIS layer"), "{message}");
}
