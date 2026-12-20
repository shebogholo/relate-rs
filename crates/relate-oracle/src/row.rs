use std::sync::Arc;

use bytes::Bytes;
use relate_common::Error;

use crate::types::{Column, FromSql};

#[derive(Debug, Clone)]
pub struct Row {
    columns: Arc<[Column]>,
    values: Vec<Option<Bytes>>,
}

impl Row {
    pub(crate) fn new(columns: Arc<[Column]>, values: Vec<Option<Bytes>>) -> Self {
        Self { columns, values }
    }

    pub fn columns(&self) -> &[Column] {
        &self.columns
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn get<T: FromSql>(&self, index: impl ColumnIndex) -> Result<T, Error> {
        let position = index.position(&self.columns)?;
        let column = self
            .columns
            .get(position)
            .ok_or_else(|| Error::decode(format!("column index {position} is out of range")))?;
        crate::types::check_supported::<T>(column)?;
        crate::types::check_locator::<T>(column)?;
        let raw = self.values.get(position).and_then(Option::as_deref);
        T::from_sql(column, raw)
    }

    pub fn get_raw(&self, index: impl ColumnIndex) -> Result<Option<&[u8]>, Error> {
        let position = index.position(&self.columns)?;
        Ok(self.values.get(position).and_then(Option::as_deref))
    }
}

pub trait ColumnIndex {
    fn position(&self, columns: &[Column]) -> Result<usize, Error>;
}

impl ColumnIndex for usize {
    fn position(&self, columns: &[Column]) -> Result<usize, Error> {
        if *self < columns.len() {
            Ok(*self)
        } else {
            Err(Error::decode(format!(
                "column index {self} is out of range: the row has {} columns",
                columns.len()
            )))
        }
    }
}

impl ColumnIndex for &str {
    fn position(&self, columns: &[Column]) -> Result<usize, Error> {
        columns
            .iter()
            .position(|column| column.name() == *self)
            .or_else(|| {
                columns
                    .iter()
                    .position(|column| column.name().eq_ignore_ascii_case(self))
            })
            .ok_or_else(|| Error::decode(format!("the row has no column named {self:?}")))
    }
}
