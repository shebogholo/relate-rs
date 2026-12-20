use std::sync::Arc;

use relate_common::Error;

use super::{Column, FromSql, OracleType};
use crate::proto::cursor::decode_handle;
use crate::proto::describe::ColumnInfo;

#[derive(Debug, Clone)]
pub struct RefCursor {
    cursor_id: u32,
    columns: Arc<[ColumnInfo]>,
}

impl RefCursor {
    pub(crate) fn new(cursor_id: u32, columns: Vec<ColumnInfo>) -> Self {
        Self {
            cursor_id,
            columns: columns.into(),
        }
    }

    pub(crate) fn cursor_id(&self) -> u32 {
        self.cursor_id
    }

    pub(crate) fn column_info(&self) -> Arc<[ColumnInfo]> {
        self.columns.clone()
    }

    pub fn columns(&self) -> Vec<Column> {
        self.columns.iter().map(ColumnInfo::to_column).collect()
    }
}

impl FromSql for RefCursor {
    fn from_sql(column: &Column, raw: Option<&[u8]>) -> Result<Self, Error> {
        if column.oracle_type != OracleType::Cursor {
            return Err(Error::decode(format!(
                "column {} is not a REF CURSOR",
                column.name
            )));
        }
        let raw = super::require(column, raw)?;
        let handle = decode_handle(raw)?;
        Ok(Self::new(u32::from(handle.cursor_id), handle.columns))
    }
}
