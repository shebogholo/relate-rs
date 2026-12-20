use std::sync::Arc;

use bytes::Bytes;

use super::buffer::{DecodeError, Decoded, Reader, Writer, invalid};
use super::capabilities::Capabilities;
use super::constants::*;
use super::cursor::{parse_cursor_value, skip_object_value};
use super::describe::{ColumnInfo, parse_describe_info, parse_describe_message};
use super::lob::parse_locator_value;
use super::messages::{Sequence, close_cursors_piggyback, function_header};
use super::response::{Handled, Handler, parse_keyword_value_pairs, parse_rowid};
use crate::types::{BindValue, decode_urowid, encode_rowid};

const BITS_PER_BYTE: usize = 8;
const IO_VECTOR_REQUEST_MULTIPLIER: u32 = 256;
const MAX_BINDS: u32 = 65535;
const LOB_PREFETCH_FLAG: u64 = 0x0200_0000;
const MAX_RETURNED_ROWS: u32 = 10_000_000;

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
    pub batch: BatchOptions<'a>,
    pub scroll: Option<ScrollRequest>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrollRequest {
    pub orientation: u32,
    pub position: u32,
    pub is_operation: bool,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct BatchOptions<'a> {
    pub rows: Option<&'a [Vec<BindValue>]>,
    pub return_bind_start: Option<usize>,
    pub has_batch_errors: bool,
    pub has_row_counts: bool,
}

impl BatchOptions<'_> {
    fn executions(&self) -> u32 {
        self.rows.map_or(1, |rows| rows.len() as u32)
    }

    fn is_value_bind(&self, index: usize) -> bool {
        self.return_bind_start.is_none_or(|start| index < start)
    }
}

impl ExecuteRequest<'_> {
    fn needs_parse(&self) -> bool {
        self.cursor_id == 0 || self.kind == StatementKind::Ddl
    }

    fn options(&self) -> u32 {
        let mut options = 0;
        let bind_count = self.bind_count();
        let is_scroll_operation = self.scroll.is_some_and(|scroll| scroll.is_operation);
        if self.defines.is_some() {
            options |= EXEC_OPTION_DEFINE;
        } else if !is_scroll_operation {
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
        if bind_count > 0 && !is_scroll_operation {
            options |= EXEC_OPTION_BIND;
        }
        if self.batch.has_batch_errors {
            options |= EXEC_OPTION_BATCH_ERRORS;
        }
        options
    }

    fn exec_flags(&self) -> u32 {
        let mut flags = 0;
        if self.defines.is_none() {
            flags |= EXEC_FLAGS_IMPLICIT_RESULTSET;
        }
        if self.batch.has_row_counts {
            flags |= EXEC_FLAGS_DML_ROWCOUNTS;
        }
        if self.scroll.is_some() {
            flags |= EXEC_FLAGS_SCROLLABLE | EXEC_FLAGS_NO_CANCEL_ON_EOF;
        }
        flags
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
    if request.batch.has_row_counts {
        writer.u8(1);
        writer.ub4(request.batch.executions());
        writer.u8(1);
    } else {
        writer.u8(0);
        writer.ub4(0);
        writer.u8(0);
    }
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
        (false, _) => request.batch.executions(),
    };
    writer.ub4(execution_count);
    for _ in 0..5 {
        writer.ub4(0);
    }
    writer.ub4(u32::from(is_query));
    writer.ub4(0);
    writer.ub4(request.exec_flags());
    writer.ub4(request.scroll.map_or(0, |scroll| scroll.orientation));
    writer.ub4(request.scroll.map_or(0, |scroll| scroll.position));
    writer.ub4(0);
    match request.defines {
        Some(defines) => write_define_metadata(&mut writer, caps, defines),
        None if bind_count > 0 => write_binds(&mut writer, caps, request),
        None => {}
    }
    writer
}

fn write_define_metadata(writer: &mut Writer, caps: &Capabilities, defines: &[ColumnInfo]) {
    for column in defines {
        let (cont_flag, prefetch_length) = if column.fetch_ora_type != column.ora_type {
            (0, 0)
        } else {
            (
                lob_flag(column.ora_type),
                lob_prefetch_length(column.ora_type),
            )
        };
        let buffer_size = if prefetch_length > 0 {
            prefetch_length
        } else {
            column.buffer_size
        };
        write_column_metadata(
            writer,
            caps,
            ColumnMetadata {
                object_type: None,
                ora_type: column.fetch_ora_type,
                csfrm: column.csfrm,
                buffer_size,
                cont_flag,
                prefetch_length,
            },
        );
    }
}

fn lob_flag(ora_type: u8) -> u64 {
    if matches!(
        ora_type,
        ORA_TYPE_CLOB | ORA_TYPE_BLOB | ORA_TYPE_JSON | ORA_TYPE_VECTOR
    ) {
        LOB_PREFETCH_FLAG
    } else {
        0
    }
}

fn lob_prefetch_length(ora_type: u8) -> u32 {
    match ora_type {
        ORA_TYPE_JSON => JSON_MAX_LENGTH,
        ORA_TYPE_VECTOR => VECTOR_MAX_LENGTH,
        _ => 0,
    }
}

struct ColumnMetadata<'a> {
    object_type: Option<(&'a [u8], u32)>,
    ora_type: u8,
    csfrm: u8,
    buffer_size: u32,
    cont_flag: u64,
    prefetch_length: u32,
}

fn write_column_metadata(writer: &mut Writer, caps: &Capabilities, metadata: ColumnMetadata<'_>) {
    writer.u8(metadata.ora_type);
    writer.u8(BIND_USE_INDICATORS);
    writer.u8(0);
    writer.u8(0);
    writer.ub4(metadata.buffer_size);
    writer.ub4(0);
    writer.ub8(metadata.cont_flag);
    match metadata.object_type {
        Some((oid, version)) => {
            writer.bytes_with_two_lengths(Some(oid));
            writer.ub4(version);
        }
        None => {
            writer.ub4(0);
            writer.ub2(0);
        }
    }
    writer.ub2(if metadata.csfrm != 0 {
        CHARSET_ID_AL32UTF8
    } else {
        0
    });
    writer.u8(metadata.csfrm);
    writer.ub4(metadata.prefetch_length);
    if caps.has_field_version(CCAP_FIELD_VERSION_12_2) {
        writer.ub4(0);
    }
}

fn write_binds(writer: &mut Writer, caps: &Capabilities, request: &ExecuteRequest<'_>) {
    for bind in request.binds {
        write_column_metadata(
            writer,
            caps,
            ColumnMetadata {
                object_type: bind
                    .object
                    .as_deref()
                    .map(|object| (object.type_oid.as_slice(), object.version)),
                ora_type: bind.ora_type,
                csfrm: bind.csfrm,
                buffer_size: match lob_prefetch_length(bind.ora_type) {
                    0 => bind.buffer_size,
                    length => length,
                },
                cont_flag: lob_flag(bind.ora_type),
                prefetch_length: lob_prefetch_length(bind.ora_type),
            },
        );
    }
    let has_values = (0..request.binds.len()).any(|index| request.batch.is_value_bind(index));
    if !has_values {
        return;
    }
    match request.batch.rows {
        Some(rows) => {
            for row in rows {
                write_bind_row(writer, caps, request, row);
            }
        }
        None => write_bind_row(writer, caps, request, request.binds),
    }
}

fn write_bind_row(
    writer: &mut Writer,
    caps: &Capabilities,
    request: &ExecuteRequest<'_>,
    row: &[BindValue],
) {
    writer.u8(MSG_TYPE_ROW_DATA);
    let values = row
        .iter()
        .enumerate()
        .filter(|(index, _)| request.batch.is_value_bind(*index));
    if request.kind == StatementKind::Plsql {
        values.for_each(|(_, bind)| write_bind_value(writer, bind));
        return;
    }
    let is_long = |index: usize| {
        request
            .binds
            .get(index)
            .is_some_and(|metadata| metadata.is_long(caps.max_string_size))
    };
    let values: Vec<(usize, &BindValue)> = values.collect();
    for (_, bind) in values.iter().filter(|(index, _)| !is_long(*index)) {
        write_bind_value(writer, bind);
    }
    for (_, bind) in values.iter().filter(|(index, _)| is_long(*index)) {
        write_bind_value(writer, bind);
    }
}

fn write_bind_value(writer: &mut Writer, bind: &BindValue) {
    match &bind.data {
        Some(data) if bind.is_preencoded => writer.raw(data),
        Some(data) => writer.bytes_with_length(data),
        None if bind.ora_type == ORA_TYPE_BOOLEAN => {
            writer.u8(ESCAPE_CHAR);
            writer.u8(1);
        }
        None if bind.ora_type == ORA_TYPE_CURSOR => {
            writer.u8(CURSOR_NULL_PREFIX);
            writer.u8(0);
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
    pub return_bind_start: Option<usize>,
    pub returned: Vec<Vec<Vec<Option<Bytes>>>>,
    pub has_row_counts: bool,
    pub row_counts: Vec<u64>,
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

    pub fn for_returning(binds: Vec<BindValue>, return_bind_start: usize) -> Self {
        Self {
            out_binds: binds,
            return_bind_start: Some(return_bind_start),
            ..Self::default()
        }
    }

    fn parse_returned(&mut self, reader: &mut Reader<'_>, caps: &Capabilities) -> Decoded<()> {
        let start = self.return_bind_start.unwrap_or(self.out_binds.len());
        let types: Vec<u8> = self
            .out_binds
            .iter()
            .skip(start)
            .map(|bind| bind.ora_type)
            .collect();
        if self.returned.len() >= MAX_BINDS as usize * IO_VECTOR_REQUEST_MULTIPLIER as usize {
            return invalid("server sent more RETURNING results than executions");
        }
        let mut execution = Vec::with_capacity(types.len());
        for ora_type in types {
            let count = reader.ub4()?;
            if count > MAX_RETURNED_ROWS {
                return invalid(format!(
                    "server returned {count} rows for one RETURNING bind"
                ));
            }
            let mut values = Vec::with_capacity((count as usize).min(reader.remaining()));
            for _ in 0..count {
                values.push(parse_out_value(reader, ora_type, caps)?);
            }
            execution.push(values);
        }
        self.returned.push(execution);
        Ok(())
    }

    fn is_duplicate(&self, index: usize) -> bool {
        self.bit_vector.as_ref().is_some_and(|bits| {
            bits.get(index / BITS_PER_BYTE)
                .is_some_and(|byte| byte & (1 << (index % BITS_PER_BYTE)) == 0)
        })
    }

    fn parse_query_row(&self, reader: &mut Reader<'_>, caps: &Capabilities) -> Decoded<ParsedRow> {
        let mut probe = reader.scan_only();
        if let Err(DecodeError::Incomplete) = self.parse_row_values(&mut probe, caps) {
            reader.note_needed(probe.needed());
            return Err(DecodeError::Incomplete);
        }
        self.parse_row_values(reader, caps)
    }

    fn parse_row_values(&self, reader: &mut Reader<'_>, caps: &Capabilities) -> Decoded<ParsedRow> {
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
            let fetched = parse_fetch_value(reader, column, caps)?;
            parsed.saw_locator |= fetched.is_locator;
            if fetched.is_truncated && parsed.truncated_column.is_none() {
                parsed.truncated_column = Some(column.name.clone());
            }
            parsed.values.push(fetched.value);
        }
        Ok(parsed)
    }

    fn parse_out_values(
        &self,
        reader: &mut Reader<'_>,
        caps: &Capabilities,
    ) -> Decoded<Vec<(usize, Option<Bytes>)>> {
        let mut values = Vec::new();
        for (index, bind) in self.out_binds.iter().enumerate() {
            if !self.is_output(index) {
                continue;
            }
            let value = parse_out_value(reader, bind.ora_type, caps)?;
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
                let parsed = self.parse_query_row(reader, caps)?;
                self.saw_lob_locator |= parsed.saw_locator;
                if self.truncated_column.is_none() {
                    self.truncated_column = parsed.truncated_column;
                }
                self.apply_row(parsed.values);
            }
            MSG_TYPE_ROW_DATA if self.return_bind_start.is_some() => {
                self.parse_returned(reader, caps)?;
            }
            MSG_TYPE_ROW_DATA => {
                let values = self.parse_out_values(reader, caps)?;
                self.out_values = vec![None; self.out_binds.len()];
                for (index, value) in values {
                    if let Some(slot) = self.out_values.get_mut(index) {
                        *slot = value;
                    }
                }
            }
            MSG_TYPE_PARAMETER => {
                let counts = parse_return_parameters(reader, self.has_row_counts)?;
                self.row_counts.extend(counts);
            }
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

fn parse_return_parameters(reader: &mut Reader<'_>, has_row_counts: bool) -> Decoded<Vec<u64>> {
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
    if !has_row_counts {
        return Ok(Vec::new());
    }
    let count = reader.ub4()?;
    if count > MAX_BINDS * IO_VECTOR_REQUEST_MULTIPLIER {
        return invalid(format!("server sent {count} DML row counts"));
    }
    let mut counts = Vec::with_capacity((count as usize).min(reader.remaining()));
    for _ in 0..count {
        counts.push(reader.ub8()?);
    }
    Ok(counts)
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

fn parse_fetch_value(
    reader: &mut Reader<'_>,
    column: &ColumnInfo,
    caps: &Capabilities,
) -> Decoded<FetchedValue> {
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
    let mut is_truncated = false;
    let (value, is_locator) = match fetch_type {
        ORA_TYPE_ROWID => (parse_rowid_value(reader)?, false),
        ORA_TYPE_UROWID => (parse_urowid_value(reader)?, false),
        ORA_TYPE_CLOB | ORA_TYPE_BLOB | ORA_TYPE_BFILE => (
            parse_locator_value(reader, fetch_type)?,
            fetch_type != ORA_TYPE_BFILE,
        ),
        ORA_TYPE_JSON | ORA_TYPE_VECTOR => {
            let (value, is_short) = parse_prefetched_lob(reader)?;
            is_truncated = is_short;
            (value, false)
        }
        ORA_TYPE_CURSOR => (parse_cursor_value(reader, caps)?, false),
        ORA_TYPE_OBJECT => (skip_object_value(reader)?, false),
        _ => (reader.bytes()?.map(Bytes::from), false),
    };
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

fn parse_out_value(
    reader: &mut Reader<'_>,
    ora_type: u8,
    caps: &Capabilities,
) -> Decoded<Option<Bytes>> {
    let value = match ora_type {
        ORA_TYPE_ROWID | ORA_TYPE_UROWID => {
            reader.str()?.map(|text| Bytes::from(text.into_bytes()))
        }
        ORA_TYPE_CURSOR => parse_cursor_value(reader, caps)?,
        ORA_TYPE_OBJECT => skip_object_value(reader)?,
        ORA_TYPE_CLOB | ORA_TYPE_BLOB | ORA_TYPE_BFILE => parse_locator_value(reader, ora_type)?,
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

fn parse_prefetched_lob(reader: &mut Reader<'_>) -> Decoded<(Option<Bytes>, bool)> {
    if reader.ub4()? == 0 {
        return Ok((None, false));
    }
    let size = reader.ub8()?;
    let _chunk_size = reader.ub4()?;
    let data = reader.bytes()?;
    let _locator = reader.bytes()?;
    let received = data.as_ref().map_or(0, Vec::len) as u64;
    let is_truncated = received < size && !reader.is_scan_only();
    Ok((data.map(Bytes::from), is_truncated))
}

#[cfg(test)]
mod tests {
    #[test]
    fn should_flagTruncation_when_prefetchedJsonIsShorterThanDeclared() {
        let mut writer = Writer::new();
        writer.ub4(1);
        writer.ub8(100);
        writer.ub4(8132);
        writer.bytes_with_length(b"abc");
        writer.bytes_with_length(&[1, 2]);
        let data = writer.into_inner().to_vec();

        let (value, is_truncated) = parse_prefetched_lob(&mut Reader::new(&data)).unwrap();

        assert_eq!(value.as_deref(), Some(&b"abc"[..]));
        assert!(is_truncated);
    }

    fn varchar_column(index: usize) -> ColumnInfo {
        ColumnInfo {
            name: format!("C{index}"),
            ora_type: ORA_TYPE_VARCHAR,
            csfrm: 1,
            precision: 0,
            scale: 0,
            buffer_size: 32767,
            max_size: 32767,
            is_nullable: true,
            is_json: false,
            is_oson: false,
            fetch_ora_type: ORA_TYPE_VARCHAR,
            type_name: None,
        }
    }

    #[test]
    fn should_parseWideRowInLinearTime_when_rowArrivesPacketByPacket() {
        use crate::proto::response::{Outcome, feed};
        const COLUMNS: usize = 1000;
        const PACKET: usize = 8 * 1024;
        let columns: Arc<[ColumnInfo]> = (0..COLUMNS).map(varchar_column).collect();
        let mut writer = Writer::new();
        writer.u8(MSG_TYPE_ROW_DATA);
        for _ in 0..COLUMNS {
            writer.bytes_with_length(&[b'x'; 32767]);
        }
        let data = writer.into_inner().to_vec();
        let caps = Capabilities::new();
        let mut handler = ExecuteHandler::for_query(Some(columns));
        let mut outcome = Outcome::default();
        let mut pending: Vec<u8> = Vec::new();
        let started = std::time::Instant::now();

        for packet in data.chunks(PACKET) {
            pending.extend_from_slice(packet);
            let progress = feed(&mut handler, &mut outcome, &pending, &caps).unwrap();
            pending.drain(..progress.consumed);
        }

        assert_eq!(handler.rows.len(), 1);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn should_refuseMessage_when_chunkCountIsExcessive() {
        let mut data = vec![MSG_TYPE_ROW_DATA, LONG_LENGTH_INDICATOR];
        for _ in 0..(1 << 20) + 1 {
            data.extend_from_slice(&[1, 1, b'x']);
        }
        data.push(0);
        let columns: Arc<[ColumnInfo]> = vec![varchar_column(0)].into();
        let mut handler = ExecuteHandler::for_query(Some(columns));
        let mut outcome = crate::proto::response::Outcome::default();
        let mut caps = Capabilities::new();
        caps.max_value_size = usize::MAX;

        let result = crate::proto::response::feed(&mut handler, &mut outcome, &data, &caps);

        assert!(result.is_err());
    }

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
            type_name: None,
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
            scroll: None,
            batch: BatchOptions::default(),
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
