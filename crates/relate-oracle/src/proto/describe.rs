use super::buffer::{Decoded, Reader, invalid};
use super::capabilities::Capabilities;
use super::constants::*;
use crate::types::{Column, OracleType};

const DESCRIBE_TRAILING_FIELDS: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnInfo {
    pub name: String,
    pub ora_type: u8,
    pub csfrm: u8,
    pub precision: i8,
    pub scale: i8,
    pub buffer_size: u32,
    pub max_size: u32,
    pub is_nullable: bool,
    pub is_json: bool,
    pub is_oson: bool,
    pub fetch_ora_type: u8,
    pub type_name: Option<String>,
}

impl ColumnInfo {
    pub fn to_column(&self) -> Column {
        Column {
            name: self.name.clone(),
            oracle_type: OracleType::from_wire(self.ora_type, self.csfrm),
            precision: self.precision,
            scale: self.scale,
            max_size: self.max_size,
            is_nullable: self.is_nullable,
            is_locator: self.is_fetched_as_locator(),
            type_name: self.type_name.clone(),
        }
    }

    pub fn is_lob(&self) -> bool {
        matches!(
            self.ora_type,
            ORA_TYPE_CLOB | ORA_TYPE_BLOB | ORA_TYPE_JSON | ORA_TYPE_VECTOR
        )
    }

    pub fn is_fetched_as_locator(&self) -> bool {
        matches!(
            self.ora_type,
            ORA_TYPE_CLOB | ORA_TYPE_BLOB | ORA_TYPE_BFILE
        ) && self.fetch_ora_type == self.ora_type
    }

    pub fn needs_define(&self) -> bool {
        matches!(
            self.ora_type,
            ORA_TYPE_CLOB | ORA_TYPE_BLOB | ORA_TYPE_JSON | ORA_TYPE_VECTOR
        )
    }

    pub fn defined_for_inline_fetch(mut self) -> Self {
        self.fetch_ora_type = match self.ora_type {
            ORA_TYPE_CLOB => ORA_TYPE_LONG,
            ORA_TYPE_BLOB => ORA_TYPE_LONG_RAW,
            other => other,
        };
        if self.fetch_ora_type != self.ora_type {
            self.buffer_size = MAX_LONG_LENGTH;
        }
        self
    }
}

fn qualified_type_name(schema: Option<String>, name: Option<String>) -> Option<String> {
    match (schema, name) {
        (Some(schema), Some(name)) if !name.is_empty() => Some(format!("{schema}.{name}")),
        (None, Some(name)) if !name.is_empty() => Some(name),
        _ => None,
    }
}

pub fn parse_column(reader: &mut Reader<'_>, caps: &Capabilities) -> Decoded<ColumnInfo> {
    let ora_type = reader.u8()?;
    let _flags = reader.u8()?;
    let precision = reader.u8()? as i8;
    let scale = reader.u8()? as i8;
    let buffer_size = reader.ub4()?;
    let _max_array_elements = reader.ub4()?;
    let _cont_flags = reader.ub8()?;
    let _oid = reader.bytes_with_length()?;
    let _version = reader.ub2()?;
    let _charset_id = reader.ub2()?;
    let csfrm = reader.u8()?;
    let mut max_size = reader.ub4()?;
    if ora_type == ORA_TYPE_RAW {
        max_size = buffer_size;
    }
    if caps.has_field_version(CCAP_FIELD_VERSION_12_2) {
        let _oaccolid = reader.ub4()?;
    }
    let nullable = reader.u8()?;
    let _v7_name_len = reader.u8()?;
    let name = reader.str_with_length()?.unwrap_or_default();
    let schema = reader.str_with_length()?;
    let type_name = reader.str_with_length()?;
    let _position = reader.ub2()?;
    let uds_flags = reader.ub4()?;
    skip_newer_fields(reader, caps)?;
    Ok(ColumnInfo {
        name,
        ora_type,
        csfrm,
        precision,
        scale,
        buffer_size,
        max_size,
        is_nullable: nullable != 0,
        is_json: uds_flags & UDS_FLAGS_IS_JSON != 0,
        is_oson: uds_flags & UDS_FLAGS_IS_OSON != 0,
        fetch_ora_type: ora_type,
        type_name: qualified_type_name(schema, type_name),
    })
}

fn skip_newer_fields(reader: &mut Reader<'_>, caps: &Capabilities) -> Decoded<()> {
    if caps.has_field_version(CCAP_FIELD_VERSION_23_1) {
        let _domain_schema = reader.str_with_length()?;
        let _domain_name = reader.str_with_length()?;
    }
    if caps.has_field_version(CCAP_FIELD_VERSION_23_1_EXT_3) && reader.ub4()? > 0 {
        let _ = reader.u8()?;
        let count = reader.ub4()?;
        let _ = reader.u8()?;
        for _ in 0..count {
            let _key = reader.str_with_length()?;
            let _value = reader.str_with_length()?;
            let _flags = reader.ub4()?;
        }
        let _flags = reader.ub4()?;
    }
    if caps.has_field_version(CCAP_FIELD_VERSION_23_4) {
        let _dimensions = reader.ub4()?;
        let _format = reader.u8()?;
        let _flags = reader.u8()?;
    }
    Ok(())
}

pub fn parse_describe_message(
    reader: &mut Reader<'_>,
    caps: &Capabilities,
) -> Decoded<Vec<ColumnInfo>> {
    reader.skip_bytes()?;
    parse_describe_info(reader, caps)
}

pub fn parse_describe_info(
    reader: &mut Reader<'_>,
    caps: &Capabilities,
) -> Decoded<Vec<ColumnInfo>> {
    let _max_row_size = reader.ub4()?;
    let count = reader.ub4()?;
    if count > MAX_COLUMNS {
        return invalid(format!(
            "server described {count} columns, more than {MAX_COLUMNS}"
        ));
    }
    if count > 0 {
        let _ = reader.u8()?;
    }
    let mut columns = Vec::with_capacity(count as usize);
    for _ in 0..count {
        columns.push(parse_column(reader, caps)?);
    }
    reader.skip_bytes_with_length()?;
    for _ in 0..DESCRIBE_TRAILING_FIELDS {
        let _ = reader.ub4()?;
    }
    reader.skip_bytes_with_length()?;
    Ok(columns)
}
