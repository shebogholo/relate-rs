use bytes::Bytes;
use relate_common::Error;

use super::{BindValue, Column, EncodeContext, FromSql, OracleType, ToSql};
use crate::proto::constants::*;

const VARCHAR_BUFFER_FACTOR: u32 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Out {
    ora_type: u8,
    csfrm: u8,
    buffer_size: u32,
}

impl Out {
    const fn new(ora_type: u8, csfrm: u8, buffer_size: u32) -> Self {
        Self {
            ora_type,
            csfrm,
            buffer_size,
        }
    }

    pub const fn number() -> Self {
        Self::new(ORA_TYPE_NUMBER, 0, TYPE_SIZE_NUMBER)
    }

    pub const fn varchar(max_bytes: u32) -> Self {
        Self::new(
            ORA_TYPE_VARCHAR,
            CS_FORM_IMPLICIT,
            max_bytes.saturating_mul(VARCHAR_BUFFER_FACTOR),
        )
    }

    pub const fn nvarchar(max_chars: u32) -> Self {
        Self::new(
            ORA_TYPE_VARCHAR,
            CS_FORM_NCHAR,
            max_chars.saturating_mul(VARCHAR_BUFFER_FACTOR),
        )
    }

    pub const fn raw(max_bytes: u32) -> Self {
        Self::new(ORA_TYPE_RAW, 0, max_bytes)
    }

    pub const fn binary_double() -> Self {
        Self::new(ORA_TYPE_BINARY_DOUBLE, 0, TYPE_SIZE_BINARY_DOUBLE)
    }

    pub const fn binary_float() -> Self {
        Self::new(ORA_TYPE_BINARY_FLOAT, 0, TYPE_SIZE_BINARY_FLOAT)
    }

    pub const fn date() -> Self {
        Self::new(ORA_TYPE_DATE, 0, TYPE_SIZE_DATE)
    }

    pub const fn timestamp() -> Self {
        Self::new(ORA_TYPE_TIMESTAMP, 0, TYPE_SIZE_TIMESTAMP)
    }

    pub const fn timestamp_tz() -> Self {
        Self::new(ORA_TYPE_TIMESTAMP_TZ, 0, TYPE_SIZE_TIMESTAMP_TZ)
    }

    pub const fn interval_day_to_second() -> Self {
        Self::new(ORA_TYPE_INTERVAL_DS, 0, TYPE_SIZE_INTERVAL_DS)
    }

    pub const fn interval_year_to_month() -> Self {
        Self::new(ORA_TYPE_INTERVAL_YM, 0, TYPE_SIZE_INTERVAL_YM)
    }

    pub const fn boolean() -> Self {
        Self::new(ORA_TYPE_BOOLEAN, 0, TYPE_SIZE_BOOLEAN)
    }
}

impl ToSql for Out {
    fn to_sql(&self, _context: &EncodeContext) -> Result<BindValue, Error> {
        Ok(BindValue::new(
            self.ora_type,
            self.csfrm,
            self.buffer_size.max(1),
            None,
        ))
    }
}

#[derive(Debug)]
pub struct InOut<'a> {
    value: &'a (dyn ToSql + Sync),
    max_bytes: u32,
}

impl<'a> InOut<'a> {
    pub fn new(value: &'a (dyn ToSql + Sync), max_bytes: u32) -> Self {
        Self { value, max_bytes }
    }
}

impl ToSql for InOut<'_> {
    fn to_sql(&self, context: &EncodeContext) -> Result<BindValue, Error> {
        let mut bind = self.value.to_sql(context)?;
        let requested = if matches!(bind.ora_type, ORA_TYPE_VARCHAR | ORA_TYPE_CHAR) {
            self.max_bytes.saturating_mul(VARCHAR_BUFFER_FACTOR)
        } else {
            self.max_bytes
        };
        bind.buffer_size = bind.buffer_size.max(requested);
        Ok(bind)
    }
}

#[derive(Debug, Clone, Default)]
pub struct OutValues {
    columns: Vec<Column>,
    values: Vec<Option<Option<Bytes>>>,
}

impl OutValues {
    pub(crate) fn new(
        binds: &[BindValue],
        directions: Option<&[u8]>,
        values: Vec<Option<Bytes>>,
    ) -> Self {
        let columns = binds
            .iter()
            .enumerate()
            .map(|(index, bind)| Column {
                name: format!(":{}", index + 1),
                oracle_type: OracleType::from_wire(bind.ora_type, bind.csfrm),
                precision: 0,
                scale: 0,
                max_size: bind.buffer_size,
                is_nullable: true,
            })
            .collect();
        let values = (0..binds.len())
            .map(|index| {
                let is_output = directions
                    .and_then(|directions| directions.get(index))
                    .is_some_and(|direction| *direction != BIND_DIR_INPUT);
                is_output.then(|| values.get(index).cloned().flatten())
            })
            .collect();
        Self { columns, values }
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn get<T: FromSql>(&self, index: usize) -> Result<T, Error> {
        let column = self
            .columns
            .get(index)
            .ok_or_else(|| Error::decode(format!("bind position {index} is out of range")))?;
        let value = self
            .values
            .get(index)
            .and_then(Option::as_ref)
            .ok_or_else(|| {
                Error::decode(format!(
                    "bind position {index} is not an OUT or IN OUT parameter"
                ))
            })?;
        T::from_sql(column, value.as_deref())
    }
}
