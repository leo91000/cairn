//! Decoders for SQLite TEXT columns. Keep the original column index and source
//! error so a malformed stored value can be traced to the right field.
use rusqlite::{Error, Result, Row, types::Type};
use serde::de::DeserializeOwned;
use serde_json::Value;

fn invalid(index: usize, error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::FromSqlConversionFailure(index, Type::Text, Box::new(error))
}

pub(crate) fn uuid(row: &Row<'_>, index: usize) -> Result<uuid::Uuid> {
    let value: String = row.get(index)?;
    uuid::Uuid::parse_str(&value).map_err(|error| invalid(index, error))
}

pub(crate) fn decode<T: DeserializeOwned>(index: usize, value: &str) -> Result<T> {
    serde_json::from_str(value).map_err(|error| invalid(index, error))
}

pub(crate) fn json<T: DeserializeOwned>(row: &Row<'_>, index: usize) -> Result<T> {
    decode(index, &row.get::<_, String>(index)?)
}

pub(crate) fn optional_json<T: DeserializeOwned>(row: &Row<'_>, index: usize) -> Result<Option<T>> {
    row.get::<_, Option<String>>(index)?
        .map(|value| decode(index, &value))
        .transpose()
}

/// A bare enum tag is stored as text without JSON quotes.
pub(crate) fn tag<T: DeserializeOwned>(row: &Row<'_>, index: usize) -> Result<T> {
    decode_tag(index, row.get(index)?)
}

pub(crate) fn decode_tag<T: DeserializeOwned>(index: usize, value: String) -> Result<T> {
    serde_json::from_value(Value::String(value)).map_err(|error| invalid(index, error))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_sql_null_from_json_null_and_reports_the_bad_column() {
        let connection = rusqlite::Connection::open_in_memory().unwrap();
        connection
            .query_row("SELECT NULL, 'null', 'bad', 'running'", [], |row| {
                assert_eq!(optional_json::<Value>(row, 0)?, None);
                assert_eq!(optional_json::<Value>(row, 1)?, Some(Value::Null));
                assert!(matches!(
                    json::<Value>(row, 2),
                    Err(Error::FromSqlConversionFailure(2, Type::Text, _))
                ));
                assert_eq!(
                    tag::<cairn_contracts::RunStatus>(row, 3)?,
                    cairn_contracts::RunStatus::Running
                );
                Ok(())
            })
            .unwrap();
    }
}
