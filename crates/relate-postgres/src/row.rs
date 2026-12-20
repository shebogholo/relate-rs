use std::fmt;
use std::sync::Arc;

use relate_common::Error;

use crate::proto::backend::DataRow;
use crate::types::{Format, FromSql, SqlValue, Type};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    name: String,
    ty: Type,
    format: Format,
    table_oid: u32,
    column_id: i16,
}

impl Column {
    pub(crate) fn new(name: String, ty: Type, table_oid: u32, column_id: i16) -> Self {
        Self {
            name,
            ty,
            format: ty.result_format(),
            table_oid,
            column_id,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn ty(&self) -> Type {
        self.ty
    }

    pub fn format(&self) -> Format {
        self.format
    }

    pub fn table_oid(&self) -> Option<u32> {
        (self.table_oid != 0).then_some(self.table_oid)
    }

    pub fn column_id(&self) -> Option<i16> {
        (self.column_id != 0).then_some(self.column_id)
    }
}

pub trait RowIndex: fmt::Display {
    fn index(&self, columns: &[Column]) -> Option<usize>;
}

impl RowIndex for usize {
    fn index(&self, columns: &[Column]) -> Option<usize> {
        (*self < columns.len()).then_some(*self)
    }
}

impl RowIndex for str {
    fn index(&self, columns: &[Column]) -> Option<usize> {
        columns
            .iter()
            .position(|column| column.name == self)
            .or_else(|| {
                columns
                    .iter()
                    .position(|column| column.name.eq_ignore_ascii_case(self))
            })
    }
}

impl<T: RowIndex + ?Sized> RowIndex for &T {
    fn index(&self, columns: &[Column]) -> Option<usize> {
        (**self).index(columns)
    }
}

#[derive(Clone)]
pub struct Row {
    columns: Arc<[Column]>,
    data: DataRow,
}

impl Row {
    pub(crate) fn new(columns: Arc<[Column]>, data: DataRow) -> Result<Self, Error> {
        if data.ranges.len() != columns.len() {
            return Err(Error::protocol(format!(
                "row has {} values but the statement describes {} columns",
                data.ranges.len(),
                columns.len()
            )));
        }
        Ok(Self { columns, data })
    }

    pub fn columns(&self) -> &[Column] {
        &self.columns
    }

    pub fn len(&self) -> usize {
        self.columns.len()
    }

    pub fn is_empty(&self) -> bool {
        self.columns.is_empty()
    }

    pub fn get<'a, T: FromSql<'a>>(&'a self, index: impl RowIndex) -> Result<T, Error> {
        let position = index
            .index(&self.columns)
            .ok_or_else(|| Error::decode(format!("row has no column {index}")))?;
        T::from_sql(self.value(position)?)
    }

    pub fn raw(&self, index: impl RowIndex) -> Result<SqlValue<'_>, Error> {
        let position = index
            .index(&self.columns)
            .ok_or_else(|| Error::decode(format!("row has no column {index}")))?;
        self.value(position)
    }

    fn value(&self, position: usize) -> Result<SqlValue<'_>, Error> {
        let column = self
            .columns
            .get(position)
            .ok_or_else(|| Error::decode(format!("row has no column {position}")))?;
        let raw = match self.data.ranges.get(position).copied().flatten() {
            Some((start, len)) => Some(
                self.data
                    .body
                    .get(start..start + len)
                    .ok_or_else(|| Error::protocol("row value range is outside the row"))?,
            ),
            None => None,
        };
        Ok(SqlValue::new(column.ty, column.format, raw, &column.name))
    }
}

impl fmt::Debug for Row {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Row")
            .field(
                "columns",
                &self.columns.iter().map(Column::name).collect::<Vec<_>>(),
            )
            .finish_non_exhaustive()
    }
}
