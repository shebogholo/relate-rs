use relate_common::Error;
use uuid::Uuid;

use super::{BindValue, Column, EncodeContext, FromSql, ToSql};

const UUID_LEN: usize = 16;

impl FromSql for Uuid {
    fn from_sql(column: &Column, raw: Option<&[u8]>) -> Result<Self, Error> {
        let bytes = Vec::<u8>::from_sql(column, raw)?;
        let array: [u8; UUID_LEN] = bytes.as_slice().try_into().map_err(|_| {
            Error::decode(format!(
                "column {} holds {} bytes; a UUID needs exactly {UUID_LEN} (RAW(16))",
                column.name,
                bytes.len()
            ))
        })?;
        Ok(Uuid::from_bytes(array))
    }
}

impl ToSql for Uuid {
    fn to_sql(&self, context: &EncodeContext) -> Result<BindValue, Error> {
        self.as_bytes().as_slice().to_sql(context)
    }
}
