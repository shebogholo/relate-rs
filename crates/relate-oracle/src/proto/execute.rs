use std::sync::Arc;

use bytes::Bytes;

use super::buffer::{Decoded, Reader, Writer, invalid};
use super::capabilities::Capabilities;
use super::constants::*;
use super::describe::{ColumnInfo, parse_describe_info, parse_describe_message};
use super::messages::{Sequence, close_cursors_piggyback, function_header};
use super::response::{Handled, Handler, parse_keyword_value_pairs, parse_rowid};
use crate::types::{BindValue, decode_urowid, encode_rowid};

const BITS_PER_BYTE: usize = 8;
const IO_VECTOR_REQUEST_MULTIPLIER: u32 = 256;
const MAX_BINDS: u32 = 65535;
const LOB_PREFETCH_FLAG: u64 = 0x0200_0000;

pub type RawRow = Vec<Option<Bytes>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatementKind {
    Query,
    Plsql,
    Dml,
    Ddl,
    Other,
}

#[derive(Debug)]
pub struct ExecuteRequest<'a> {
    pub cursor_id: u32,
    pub sql: &'a [u8],
    pub kind: StatementKind,
    pub binds: &'a [BindValue],
    pub prefetch_rows: u32,
    pub defines: Option<&'a [ColumnInfo]>,
    pub cursors_to_close: &'a [u32],
}

impl ExecuteRequest<'_> {
    fn needs_parse(&self) -> bool {
        self.cursor_id == 0 || self.kind == StatementKind::Ddl
    }

    fn options(&self) -> u32 {
        let mut options = 0;
        let bind_count = self.bind_count();
        if self.defines.is_some() {
            options |= EXEC_OPTION_DEFINE;
        } else {
            options |= EXEC_OPTION_EXECUTE;
        }
        if self.needs_parse() {
            options |= EXEC_OPTION_PARSE;
        }
        if self.kind == StatementKind::Query && self.prefetch_rows > 0 && self.defines.is_none() {
            options |= EXEC_OPTION_FETCH;
        }
        if self.kind != StatementKind::Plsql {
            options |= EXEC_OPTION_NOT_PLSQL;
        } else if bind_count > 0 {
            options |= EXEC_OPTION_PLSQL_BIND;
        }
        if bind_count > 0 {
            options |= EXEC_OPTION_BIND;
        }
        options
    }

    fn bind_count(&self) -> u32 {
        if self.defines.is_some() {
            0
        } else {
            self.binds.len() as u32
        }
    }
}

pub fn execute_request(
    caps: &Capabilities,
    sequence: &mut Sequence,
    request: &ExecuteRequest<'_>,
) -> Writer {
    let mut writer = Writer::new();
    close_cursors_piggyback(&mut writer, caps, sequence, request.cursors_to_close);
    function_header(&mut writer, caps, sequence, FUNC_EXECUTE);
    let bind_count = request.bind_count();
    let is_query = request.kind == StatementKind::Query;
    let iterations = if is_query { request.prefetch_rows } else { 1 };
    writer.ub4(request.options());
    writer.ub4(request.cursor_id);
    if request.needs_parse() {
        writer.u8(1);
        writer.ub4(request.sql.len() as u32);
    } else {
        writer.u8(0);
        writer.ub4(0);
    }
    writer.u8(1);
    writer.ub4(EXEC_AL8I4_LENGTH);
    writer.u8(0);
    writer.u8(0);
    writer.ub4(0);
    writer.ub4(iterations);
    writer.ub4(MAX_LONG_LENGTH);
    writer.u8(u8::from(bind_count > 0));
    writer.ub4(bind_count);
    for _ in 0..5 {
        writer.u8(0);
    }
    match request.defines {
        Some(defines) => {
            writer.u8(1);
            writer.ub4(defines.len() as u32);
        }
        None => {
            writer.u8(0);
            writer.ub4(0);
        }
    }
    writer.ub4(0);
    writer.u8(0);
    writer.u8(1);
    writer.u8(0);
    writer.ub4(0);
    writer.u8(0);
    writer.ub4(0);
    writer.ub4(0);
    writer.u8(0);
    writer.ub4(0);
    writer.u8(0);
    if caps.has_field_version(CCAP_FIELD_VERSION_12_2) {
        writer.u8(0);
        writer.ub4(0);
        writer.u8(0);
        writer.ub4(0);
        writer.u8(0);
        if caps.has_field_version(CCAP_FIELD_VERSION_12_2_EXT1) {
            writer.u8(0);
            writer.ub4(0);
        }
    }
    if request.needs_parse() {
        writer.bytes_with_length(request.sql);
        writer.ub4(1);
    } else {
        writer.ub4(0);
    }
    let execution_count = match (is_query, request.cursor_id) {
        (true, 0) => 0,
        (true, _) => iterations,
        (false, _) => 1,
    };
    writer.ub4(execution_count);
    for _ in 0..5 {
        writer.ub4(0);
    }
    writer.ub4(u32::from(is_query));
    writer.ub4(0);
    writer.ub4(if request.defines.is_none() {
        EXEC_FLAGS_IMPLICIT_RESULTSET
    } else {
        0
    });
    writer.ub4(0);
    writer.ub4(0);
    writer.ub4(0);
    match request.defines {
        Some(defines) => write_define_metadata(&mut writer, caps, defines),
        None if bind_count > 0 => write_binds(&mut writer, caps, request.binds, request.kind),
        None => {}
    }
    writer
}

fn write_define_metadata(writer: &mut Writer, caps: &Capabilities, defines: &[ColumnInfo]) {
    for column in defines {
        let cont_flag = if column.fetch_ora_type != column.ora_type {
            0
        } else {
            lob_flag(column.ora_type)
        };
        write_column_metadata(
            writer,
            caps,
            column.fetch_ora_type,
            column.csfrm,
            column.buffer_size,
            cont_flag,
        );
    }
}

fn lob_flag(ora_type: u8) -> u64 {
    if matches!(ora_type, ORA_TYPE_CLOB | ORA_TYPE_BLOB) {
        LOB_PREFETCH_FLAG
    } else {
        0
    }
}

fn write_column_metadata(
    writer: &mut Writer,
    caps: &Capabilities,
    ora_type: u8,
    csfrm: u8,
    buffer_size: u32,
    cont_flag: u64,
) {
    writer.u8(ora_type);
    writer.u8(BIND_USE_INDICATORS);
    writer.u8(0);
    writer.u8(0);
    writer.ub4(buffer_size);
    writer.ub4(0);
    writer.ub8(cont_flag);
    writer.ub4(0);
    writer.ub2(0);
    writer.ub2(if csfrm != 0 { CHARSET_ID_AL32UTF8 } else { 0 });
    writer.u8(csfrm);
    writer.ub4(0);
    if caps.has_field_version(CCAP_FIELD_VERSION_12_2) {
        writer.ub4(0);
    }
}

fn write_binds(writer: &mut Writer, caps: &Capabilities, binds: &[BindValue], kind: StatementKind) {
    for bind in binds {
        write_column_metadata(writer, caps, bind.ora_type, bind.csfrm, bind.buffer_size, 0);
    }
    writer.u8(MSG_TYPE_ROW_DATA);
    if kind == StatementKind::Plsql {
        binds.iter().for_each(|bind| write_bind_value(writer, bind));
        return;
    }
    let is_long = |bind: &BindValue| bind.is_long(caps.max_string_size);
    for bind in binds.iter().filter(|bind| !is_long(bind)) {
        write_bind_value(writer, bind);
    }
    for bind in binds.iter().filter(|bind| is_long(bind)) {
        write_bind_value(writer, bind);
    }
}

fn write_bind_value(writer: &mut Writer, bind: &BindValue) {
    match &bind.data {
        Some(data) => writer.bytes_with_length(data),
        None if bind.ora_type == ORA_TYPE_BOOLEAN => {
            writer.u8(ESCAPE_CHAR);
            writer.u8(1);
        }
        None => writer.u8(0),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImplicitResult {
    pub cursor_id: u16,
    pub columns: Vec<ColumnInfo>,
}

#[derive(Debug, Default)]
pub struct ExecuteHandler {
    pub is_query: bool,
    pub columns: Option<Arc<[ColumnInfo]>>,
    pub described: Option<Arc<[ColumnInfo]>>,
    pub rows: Vec<RawRow>,
    pub previous: Option<RawRow>,
    pub bit_vector: Option<Vec<u8>>,
    pub out_binds: Vec<BindValue>,
    pub bind_directions: Option<Vec<u8>>,
    pub out_values: Vec<Option<Bytes>>,
    pub implicit_results: Vec<ImplicitResult>,
    pub saw_lob_locator: bool,
    pub truncated_column: Option<String>,
    pub needs_flush_out_binds: bool,
}

impl ExecuteHandler {
    pub fn for_query(columns: Option<Arc<[ColumnInfo]>>) -> Self {
        Self {
            is_query: true,
            columns,
            ..Self::default()
        }
    }

    pub fn for_statement(binds: Vec<BindValue>) -> Self {
        Self {
            out_binds: binds,
            ..Self::default()
        }
    }

    fn is_duplicate(&self, index: usize) -> bool {
        self.bit_vector.as_ref().is_some_and(|bits| {
            bits.get(index / BITS_PER_BYTE)
                .is_some_and(|byte| byte & (1 << (index % BITS_PER_BYTE)) == 0)
        })
    }

    fn parse_query_row(&self, reader: &mut Reader<'_>) -> Decoded<ParsedRow> {
        let Some(columns) = &self.columns else {
            return invalid("server sent row data before describing the columns");
        };
        let mut parsed = ParsedRow {
            values: Vec::with_capacity(columns.len()),
            saw_locator: false,
            truncated_column: None,
        };
        for (index, column) in columns.iter().enumerate() {
            if self.is_duplicate(index) {
                let previous = self
                    .previous
                    .as_ref()
                    .and_then(|row| row.get(index).cloned())
                    .flatten();
                parsed.values.push(previous);
                continue;
            }
            let fetched = parse_fetch_value(reader, column)?;
            parsed.saw_locator |= fetched.is_locator;
            if fetched.is_truncated && parsed.truncated_column.is_none() {
                parsed.truncated_column = Some(column.name.clone());
            }
            parsed.values.push(fetched.value);
        }
        Ok(parsed)
    }

    fn parse_out_values(&self, reader: &mut Reader<'_>) -> Decoded<Vec<(usize, Option<Bytes>)>> {
        let mut values = Vec::new();
        for (index, bind) in self.out_binds.iter().enumerate() {
            if !self.is_output(index) {
                continue;
            }
            let value = parse_out_value(reader, bind.ora_type)?;
            values.push((index, value));
        }
        Ok(values)
    }

    fn is_output(&self, index: usize) -> bool {
        self.bind_directions
            .as_ref()
            .and_then(|directions| directions.get(index))
            .is_some_and(|direction| *direction != BIND_DIR_INPUT)
    }

    fn apply_row(&mut self, row: RawRow) {
        self.previous = Some(row.clone());
        self.rows.push(row);
        self.bit_vector = None;
    }

    fn column_count(&self) -> usize {
        self.columns.as_ref().map_or(0, |columns| columns.len())
    }
}

impl Handler for ExecuteHandler {
    fn handle(
        &mut self,
        message_type: u8,
        reader: &mut Reader<'_>,
        caps: &Capabilities,
    ) -> Decoded<Handled> {
        match message_type {
            MSG_TYPE_DESCRIBE_INFO => {
                let columns: Arc<[ColumnInfo]> = parse_describe_message(reader, caps)?.into();
                self.columns = Some(columns.clone());
                self.described = Some(columns);
            }
            MSG_TYPE_ROW_HEADER => {
                if let Some(bits) = parse_row_header(reader)? {
                    self.bit_vector = Some(bits);
                }
            }
            MSG_TYPE_BIT_VECTOR => {
                let _columns_sent = reader.ub2()?;
                let len = self.column_count().div_ceil(BITS_PER_BYTE);
                self.bit_vector = Some(reader.raw(len)?.to_vec());
            }
            MSG_TYPE_ROW_DATA if self.is_query => {
                let parsed = self.parse_query_row(reader)?;
                self.saw_lob_locator |= parsed.saw_locator;
                if self.truncated_column.is_none() {
                    self.truncated_column = parsed.truncated_column;
                }
                self.apply_row(parsed.values);
            }
            MSG_TYPE_ROW_DATA => {
                let values = self.parse_out_values(reader)?;
                self.out_values = vec![None; self.out_binds.len()];
                for (index, value) in values {
                    if let Some(slot) = self.out_values.get_mut(index) {
                        *slot = value;
                    }
                }
            }
            MSG_TYPE_PARAMETER => parse_return_parameters(reader)?,
            MSG_TYPE_IO_VECTOR => {
                let directions = parse_io_vector(reader)?;
                self.bind_directions = Some(directions);
            }
            MSG_TYPE_IMPLICIT_RESULTSET => {
                let results = parse_implicit_results(reader, caps)?;
                self.implicit_results.extend(results);
            }
            MSG_TYPE_FLUSH_OUT_BINDS => {
                self.needs_flush_out_binds = true;
                return Ok(Handled::EndOfResponse);
            }
            _ => return Ok(Handled::NotHandled),
        }
        Ok(Handled::Continue)
    }
}

fn parse_row_header(reader: &mut Reader<'_>) -> Decoded<Option<Vec<u8>>> {
    let _flags = reader.u8()?;
    let _requests = reader.ub2()?;
    let _iteration = reader.ub4()?;
    let _iterations = reader.ub4()?;
    let _buffer_len = reader.ub2()?;
    let len = reader.ub4()? as usize;
    let bits = if len > 0 {
        let _repeated = reader.u8()?;
        Some(reader.raw(len)?.to_vec())
    } else {
        None
    };
    reader.skip_bytes_with_length()?;
    Ok(bits)
}

fn parse_return_parameters(reader: &mut Reader<'_>) -> Decoded<()> {
    let count = reader.ub2()?;
    for _ in 0..count {
        let _ = reader.ub4()?;
    }
    let len = reader.ub2()?;
    reader.skip(usize::from(len))?;
    let pairs = reader.ub2()?;
    let _ = parse_keyword_value_pairs(reader, pairs)?;
    let len = reader.ub2()?;
    reader.skip(usize::from(len))?;
    Ok(())
}

fn parse_io_vector(reader: &mut Reader<'_>) -> Decoded<Vec<u8>> {
    let _flag = reader.u8()?;
    let requests = u32::from(reader.ub2()?);
    let iterations = reader.ub4()?;
    let count = iterations
        .checked_mul(IO_VECTOR_REQUEST_MULTIPLIER)
        .and_then(|value| value.checked_add(requests))
        .filter(|count| *count <= MAX_BINDS);
    let Some(count) = count else {
        return invalid("server sent an IO vector with too many binds");
    };
    let _iterations_this_time = reader.ub4()?;
    let _uac_len = reader.ub2()?;
    let len = reader.ub2()?;
    reader.skip(usize::from(len))?;
    let len = reader.ub2()?;
    reader.skip(usize::from(len))?;
    Ok(reader.raw(count as usize)?.to_vec())
}

fn parse_implicit_results(
    reader: &mut Reader<'_>,
    caps: &Capabilities,
) -> Decoded<Vec<ImplicitResult>> {
    let count = reader.ub4()?;
    if count > MAX_COLUMNS {
        return invalid("server sent too many implicit results");
    }
    let mut results = Vec::new();
    for _ in 0..count {
        let len = reader.u8()?;
        reader.skip(usize::from(len))?;
        let columns = parse_describe_info(reader, caps)?;
        let cursor_id = reader.ub2()?;
        results.push(ImplicitResult { cursor_id, columns });
    }
    Ok(results)
}

#[derive(Debug)]
struct ParsedRow {
    values: RawRow,
    saw_locator: bool,
    truncated_column: Option<String>,
}

#[derive(Debug)]
struct FetchedValue {
    value: Option<Bytes>,
    is_locator: bool,
    is_truncated: bool,
}

fn parse_fetch_value(reader: &mut Reader<'_>, column: &ColumnInfo) -> Decoded<FetchedValue> {
    let fetch_type = column.fetch_ora_type;
    let is_variable = matches!(
        fetch_type,
        ORA_TYPE_LONG | ORA_TYPE_LONG_RAW | ORA_TYPE_UROWID
    );
    if column.buffer_size == 0 && !is_variable {
        return Ok(FetchedValue {
            value: None,
            is_locator: false,
            is_truncated: false,
        });
    }
    let (value, is_locator) = match fetch_type {
        ORA_TYPE_ROWID => (parse_rowid_value(reader)?, false),
        ORA_TYPE_UROWID => (parse_urowid_value(reader)?, false),
        ORA_TYPE_CLOB | ORA_TYPE_BLOB | ORA_TYPE_BFILE => {
            (skip_lob_locator(reader, fetch_type)?, true)
        }
        ORA_TYPE_JSON | ORA_TYPE_VECTOR => (parse_prefetched_lob(reader)?, false),
        ORA_TYPE_CURSOR | ORA_TYPE_OBJECT => {
            return invalid(format!(
                "column {} has a REF CURSOR or object type, which relate cannot fetch yet",
                column.name
            ));
        }
        _ => (reader.bytes()?.map(Bytes::from), false),
    };
    let mut is_truncated = false;
    if matches!(fetch_type, ORA_TYPE_LONG | ORA_TYPE_LONG_RAW) {
        let _indicator = reader.sb4()?;
        is_truncated = reader.ub4()? == ERR_COLUMN_TRUNCATED;
    }
    Ok(FetchedValue {
        value,
        is_locator,
        is_truncated,
    })
}

fn parse_out_value(reader: &mut Reader<'_>, ora_type: u8) -> Decoded<Option<Bytes>> {
    let value = match ora_type {
        ORA_TYPE_ROWID | ORA_TYPE_UROWID => {
            reader.str()?.map(|text| Bytes::from(text.into_bytes()))
        }
        ORA_TYPE_CLOB | ORA_TYPE_BLOB | ORA_TYPE_BFILE | ORA_TYPE_CURSOR | ORA_TYPE_OBJECT => {
            return invalid("LOB, REF CURSOR and object OUT binds are not supported yet");
        }
        _ => reader.bytes()?.map(Bytes::from),
    };
    let actual_len = reader.sb4()?;
    if actual_len < 0 && ora_type == ORA_TYPE_BOOLEAN {
        return Ok(None);
    }
    if actual_len > 0 && value.is_some() {
        return invalid(format!(
            "OUT bind value was truncated by the server to {actual_len} bytes"
        ));
    }
    Ok(value)
}

fn parse_rowid_value(reader: &mut Reader<'_>) -> Decoded<Option<Bytes>> {
    let len = reader.u8()?;
    if len == 0 || len == NULL_LENGTH_INDICATOR {
        return Ok(None);
    }
    let parts = parse_rowid(reader)?;
    Ok(encode_rowid(&parts).map(|text| Bytes::from(text.into_bytes())))
}

fn parse_urowid_value(reader: &mut Reader<'_>) -> Decoded<Option<Bytes>> {
    if reader.bytes()?.is_none() {
        return Ok(None);
    }
    match reader.bytes()? {
        None => Ok(None),
        Some(raw) => Ok(Some(Bytes::from(decode_urowid(&raw)?.into_bytes()))),
    }
}

fn skip_lob_locator(reader: &mut Reader<'_>, ora_type: u8) -> Decoded<Option<Bytes>> {
    if reader.ub4()? == 0 {
        return Ok(None);
    }
    if ora_type != ORA_TYPE_BFILE {
        let _size = reader.ub8()?;
        let _chunk_size = reader.ub4()?;
    }
    let _locator = reader.bytes()?;
    Ok(None)
}

fn parse_prefetched_lob(reader: &mut Reader<'_>) -> Decoded<Option<Bytes>> {
    if reader.ub4()? == 0 {
        return Ok(None);
    }
    let _size = reader.ub8()?;
    let _chunk_size = reader.ub4()?;
    let data = reader.bytes()?;
    let _locator = reader.bytes()?;
    Ok(data.map(Bytes::from))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::response::{Outcome, feed};

    fn number_column(name: &str) -> ColumnInfo {
        ColumnInfo {
            name: name.into(),
            ora_type: ORA_TYPE_NUMBER,
            csfrm: 0,
            precision: 0,
            scale: 0,
            buffer_size: 22,
            max_size: 22,
            is_nullable: true,
            is_json: false,
            is_oson: false,
            fetch_ora_type: ORA_TYPE_NUMBER,
        }
    }

    #[test]
    fn should_copyPreviousValue_when_bitVectorMarksDuplicate() {
        let columns: Arc<[ColumnInfo]> = vec![number_column("A"), number_column("B")].into();
        let mut writer = Writer::new();
        writer.u8(MSG_TYPE_ROW_DATA);
        writer.bytes_with_length(&[0xc1, 2]);
        writer.bytes_with_length(&[0xc1, 3]);
        writer.u8(MSG_TYPE_BIT_VECTOR);
        writer.ub2(1);
        writer.u8(0b0000_0010);
        writer.u8(MSG_TYPE_ROW_DATA);
        writer.bytes_with_length(&[0xc1, 4]);
        let data = writer.into_inner();
        let caps = Capabilities::new();
        let mut handler = ExecuteHandler::for_query(Some(columns));
        let mut outcome = Outcome::default();

        feed(&mut handler, &mut outcome, &data, &caps).unwrap();

        assert_eq!(handler.rows.len(), 2);
        assert_eq!(handler.rows[1][0].as_deref(), Some(&[0xc1, 2][..]));
        assert_eq!(handler.rows[1][1].as_deref(), Some(&[0xc1, 4][..]));
    }

    #[test]
    fn should_failParse_when_rowDataArrivesWithoutColumns() {
        let caps = Capabilities::new();
        let mut handler = ExecuteHandler::for_query(None);
        let mut outcome = Outcome::default();

        assert!(feed(&mut handler, &mut outcome, &[MSG_TYPE_ROW_DATA, 0], &caps).is_err());
    }

    #[test]
    fn should_setParseOption_when_cursorIsNew() {
        let request = ExecuteRequest {
            cursor_id: 0,
            sql: b"select 1 from dual",
            kind: StatementKind::Query,
            binds: &[],
            prefetch_rows: 50,
            defines: None,
            cursors_to_close: &[],
        };

        let options = request.options();

        assert_ne!(options & EXEC_OPTION_PARSE, 0);
        assert_ne!(options & EXEC_OPTION_FETCH, 0);
        assert_ne!(options & EXEC_OPTION_NOT_PLSQL, 0);
        assert_eq!(options & EXEC_OPTION_BIND, 0);
    }

    proptest::proptest! {
        #[test]
        fn should_neverPanic_when_feedingArbitraryRows(data: Vec<u8>) {
            let columns: Arc<[ColumnInfo]> = vec![number_column("A")].into();
            let caps = Capabilities::new();
            let mut handler = ExecuteHandler::for_query(Some(columns));
            let mut outcome = Outcome::default();
            let _ = feed(&mut handler, &mut outcome, &data, &caps);
        }
    }
}
