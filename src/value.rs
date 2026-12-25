//! The types of columns, and rows as Arrow. A value that does not have the type of its column is NULL: sources mix texts
//! and numbers.

use std::borrow::Cow;
use std::sync::Arc;

use dbdcx::Error;
use dbdcx::arrow_array::builder::{
    Date32Builder, Float64Builder, Int32Builder, Int64Builder, StringBuilder, TimestampMicrosecondBuilder,
};
use dbdcx::arrow_array::{ArrayRef, RecordBatch};
use dbdcx::arrow_schema::TimeUnit;
use dbdcx::arrow_schema::{DataType, Field, Schema, SchemaRef};
use dbdcx::functions::Worker;
use serde::{Deserialize, Serialize};

/// Rows per output, unless their texts reach `OUTPUT_BYTES` first.
const OUTPUT_ROWS: usize = 8 * 1024;
/// Bytes of text per output, which must not exceed 16 MiB.
const OUTPUT_BYTES: usize = 4 * 1024 * 1024;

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

/// A value as a source has it, as text; None for NULL.
pub type Cell<'a> = Option<Cow<'a, str>>;

pub fn schema(columns: &[Column]) -> Schema {
    let field = |(name, kind): &Column| {
        let data_type = match kind {
            Type::Varchar => DataType::Utf8,
            Type::BigInt => DataType::Int64,
            Type::Integer => DataType::Int32,
            Type::Double => DataType::Float64,
            Type::Date => DataType::Date32,
            Type::Timestamp => DataType::Timestamp(TimeUnit::Microsecond, None),
            Type::Geometry => DataType::Utf8,
        };
        Field::new(name.to_string(), data_type, true)
    };
    Schema::new(columns.iter().map(field).collect::<Vec<_>>())
}

fn double(text: &str) -> Option<f64> {
    text.trim().parse().ok()
}

/// Rounds numbers with a fraction.
fn integer(text: &str) -> Option<i64> {
    // 2^63 is no i64, and every double below it is one
    let rounded = || {
        double(text)
            .map(f64::round)
            .filter(|value| value.abs() < 9_223_372_036_854_775_808.0)
    };
    text.trim().parse().ok().or_else(|| rounded().map(|value| value as i64))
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

enum Builder {
    Text(StringBuilder),
    BigInt(Int64Builder),
    Integer(Int32Builder),
    Double(Float64Builder),
    Date(Date32Builder),
    Timestamp(TimestampMicrosecondBuilder),
}

/// Collects rows into outputs.
pub struct BatchBuilder {
    schema: SchemaRef,
    kinds: Vec<Type>,
    builders: Vec<Builder>,
    rows: usize,
    bytes: usize,
}

impl BatchBuilder {
    pub fn new(columns: &[Column]) -> Self {
        let kinds: Vec<_> = columns.iter().map(|(_, kind)| *kind).collect();
        Self {
            schema: Arc::new(schema(columns)),
            builders: builders(&kinds),
            kinds,
            rows: 0,
            bytes: 0,
        }
    }

    /// Adds a row with a value for every column.
    pub fn add<'a>(&mut self, cells: impl IntoIterator<Item = Cell<'a>>) {
        for (builder, cell) in self.builders.iter_mut().zip(cells) {
            let cell = cell.as_deref();
            match builder {
                Builder::Text(builder) => {
                    self.bytes += cell.map_or(0, str::len);
                    builder.append_option(cell);
                }
                Builder::BigInt(builder) => builder.append_option(cell.and_then(integer)),
                Builder::Integer(builder) => {
                    builder.append_option(cell.and_then(integer).and_then(|value| value.try_into().ok()));
                }
                Builder::Double(builder) => builder.append_option(cell.and_then(double)),
                Builder::Date(builder) => builder.append_option(cell.and_then(date)),
                Builder::Timestamp(builder) => {
                    builder.append_option(cell.and_then(integer).and_then(|value| value.checked_mul(1000)));
                }
            }
        }
        self.rows += 1;
    }

    pub fn is_full(&self) -> bool {
        self.rows >= OUTPUT_ROWS || self.bytes >= OUTPUT_BYTES
    }

    /// Emits the rows since the last output, if there are any.
    pub async fn emit(&mut self, worker: &mut Worker) -> Result<(), Error> {
        if self.rows == 0 {
            return Ok(());
        }
        let output = self.finish()?;
        worker.emit_rows(&output).await?;
        worker.progress(output.num_rows() as u64);
        Ok(())
    }

    fn finish(&mut self) -> Result<RecordBatch, Error> {
        let builders = std::mem::replace(&mut self.builders, builders(&self.kinds));
        let finish = |builder| -> ArrayRef {
            match builder {
                Builder::Text(mut builder) => Arc::new(builder.finish()),
                Builder::BigInt(mut builder) => Arc::new(builder.finish()),
                Builder::Integer(mut builder) => Arc::new(builder.finish()),
                Builder::Double(mut builder) => Arc::new(builder.finish()),
                Builder::Date(mut builder) => Arc::new(builder.finish()),
                Builder::Timestamp(mut builder) => Arc::new(builder.finish()),
            }
        };
        (self.rows, self.bytes) = (0, 0);
        RecordBatch::try_new(self.schema.clone(), builders.into_iter().map(finish).collect())
            .map_err(|e| Error::new(e.to_string()))
    }
}

fn builders(kinds: &[Type]) -> Vec<Builder> {
    let builder = |kind: &Type| match kind {
        Type::Varchar => Builder::Text(StringBuilder::new()),
        Type::Geometry => Builder::Text(StringBuilder::new()),
        Type::BigInt => Builder::BigInt(Int64Builder::new()),
        Type::Integer => Builder::Integer(Int32Builder::new()),
        Type::Double => Builder::Double(Float64Builder::new()),
        Type::Date => Builder::Date(Date32Builder::new()),
        Type::Timestamp => Builder::Timestamp(TimestampMicrosecondBuilder::new()),
    };
    kinds.iter().map(builder).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_are_exact_or_rounded() {
        assert_eq!(integer("9007199254740993"), Some(9_007_199_254_740_993));
        assert_eq!(integer(" 12.5 "), Some(13));
        assert_eq!(integer("-2.4"), Some(-2));
        assert_eq!(integer("1e30"), None);
        assert_eq!(integer("x"), None);
        assert_eq!(integer("NaN"), None);
    }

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
    fn values_of_another_type_are_null() {
        let kinds = [Type::Varchar, Type::BigInt, Type::Integer, Type::Double, Type::Date];
        let mut builder = BatchBuilder::new(&kinds.map(|kind| (Default::default(), kind)));
        builder.add(kinds.map(|_| Some("n/a".into())));
        let batch = builder.finish().unwrap();
        let nulls: usize = batch.columns().iter().map(|column| column.null_count()).sum();
        assert_eq!((batch.num_rows(), nulls), (1, kinds.len() - 1));
        assert_eq!(builder.rows, 0);
    }
}
