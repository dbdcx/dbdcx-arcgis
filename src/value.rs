//! The types of columns, and JSON records as Arrow.

use std::sync::Arc;

use dbdcx::Error;
use dbdcx::arrow_array::{
    ArrayRef, Date32Array, Float64Array, Int32Array, Int64Array, RecordBatch, StringArray, TimestampMicrosecondArray,
};
use dbdcx::arrow_schema::{DataType, Field, Schema, TimeUnit};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::geometry;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub enum Type {
    Varchar,
    BigInt,
    Integer,
    Double,
    Date,
    /// From milliseconds since 1970
    Timestamp,
    /// WKT, which SQL casts to a geography
    Geometry,
}

/// The name and the type of a column.
pub type Column = (String, Type);

pub fn schema(columns: &[Column]) -> Schema {
    let field = |(name, kind): &Column| {
        let data_type = match kind {
            Type::Varchar => DataType::Utf8,
            Type::BigInt => DataType::Int64,
            Type::Integer => DataType::Int32,
            Type::Double => DataType::Float64,
            Type::Date => DataType::Date32,
            Type::Timestamp => DataType::Timestamp(TimeUnit::Microsecond, Some("UTC".into())),
            Type::Geometry => DataType::Utf8,
        };
        Field::new(name.to_string(), data_type, true)
    };
    Schema::new(columns.iter().map(field).collect::<Vec<_>>())
}

/// The days since 1970 of a text that begins with `YYYY-MM-DD`.
fn date(text: &str) -> Option<i32> {
    let (date, rest) = text.trim().split_at_checked(10)?;
    if !(rest.is_empty() || rest.starts_with(['T', ' '])) {
        return None;
    }
    let mut parts = date.split('-').map(str::parse::<i32>);
    let (year, month, day) = (parts.next()?.ok()?, parts.next()?.ok()?, parts.next()?.ok()?);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        2 => 28 + i32::from(leap),
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return None,
    };
    if !(1..=days).contains(&day) || parts.next().is_some() {
        return None;
    }
    // Years that begin in March, so that the leap day is the last one
    let (year, month) = if month > 2 {
        (year, month - 3)
    } else {
        (year - 1, month + 9)
    };
    let day_of_year = (153 * month + 2) / 5 + day - 1;
    Some(365 * year + year.div_euclid(4) - year.div_euclid(100) + year.div_euclid(400) + day_of_year - 719_468)
}

/// Records as rows. A value that does not have the type of its column is NULL.
/// The values are in the object `properties`.
pub fn rows(records: &[Value], columns: &[Column]) -> Result<RecordBatch, Error> {
    let column = |(name, kind): &Column| -> ArrayRef {
        let values = records.iter().map(|record| record["properties"].get(name));
        match kind {
            Type::Varchar => Arc::new(StringArray::from_iter(values.map(|value| value?.as_str()))),
            Type::BigInt => Arc::new(Int64Array::from_iter(values.map(|value| value?.as_i64()))),
            Type::Integer => Arc::new(Int32Array::from_iter(
                values.map(|value| value?.as_i64()?.try_into().ok()),
            )),
            Type::Double => Arc::new(Float64Array::from_iter(values.map(|value| value?.as_f64()))),
            Type::Date => Arc::new(Date32Array::from_iter(values.map(|value| date(value?.as_str()?)))),
            Type::Timestamp => Arc::new(
                TimestampMicrosecondArray::from_iter(values.map(|value| value?.as_i64()?.checked_mul(1000)))
                    .with_timezone("UTC"),
            ),
            Type::Geometry => Arc::new(StringArray::from_iter(
                records.iter().map(|record| geometry::from_geojson(&record["geometry"])),
            )),
        }
    };
    RecordBatch::try_new(Arc::new(schema(columns)), columns.iter().map(column).collect())
        .map_err(|e| Error::new(e.to_string()))
}

#[cfg(test)]
mod tests {
    use dbdcx::arrow_array::Array;
    use serde_json::json;

    use super::*;

    #[test]
    fn dates_are_days_since_1970() {
        for (text, days) in [
            ("1970-01-01", Some(0)),
            ("1969-12-31", Some(-1)),
            ("2000-02-29", Some(11_016)),
            ("2026-12-25T10:00:00", Some(20_812)),
            ("2023-02-29", None),
            ("2023-13-01", None),
            ("2023-01-01x", None),
            ("25.12.2026", None),
        ] {
            assert_eq!(date(text), days, "{text}");
        }
    }

    #[test]
    fn values_have_the_type_of_their_column_or_are_null() {
        let columns = [
            ("varchar".into(), Type::Varchar),
            ("bigint".into(), Type::BigInt),
            ("integer".into(), Type::Integer),
            ("double".into(), Type::Double),
            ("date".into(), Type::Date),
            ("timestamp".into(), Type::Timestamp),
            ("geometry".into(), Type::Geometry),
        ];
        let records = [
            json!({
                "properties": {
                    "varchar": "a", "bigint": 9007199254740993_i64, "integer": 7, "double": 1.5, "date": "1970-01-02",
                    "timestamp": 1000
                },
                "geometry": {"type": "Point", "coordinates": [1, 2]}
            }),
            json!({
                "properties": {
                    "varchar": [], "bigint": "n/a", "integer": "n/a", "double": "n/a", "date": "n/a",
                    "timestamp": "n/a"
                },
                "geometry": null
            }),
            json!({"properties": null}),
        ];
        let rows = rows(&records, &columns).unwrap();
        for column in rows.columns() {
            let nulls: Vec<_> = (0..3).map(|row| column.is_null(row)).collect();
            assert_eq!(nulls, [false, true, true], "{}", column.data_type());
        }
    }
}
