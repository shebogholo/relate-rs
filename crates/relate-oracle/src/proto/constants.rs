pub const PACKET_HEADER_SIZE: usize = 8;
pub const DATA_FLAGS_SIZE: usize = 2;
pub const MAX_PACKET_SIZE: usize = 2 * 1024 * 1024;
pub const MIN_PACKET_SIZE: usize = PACKET_HEADER_SIZE;

pub const PACKET_TYPE_CONNECT: u8 = 1;
pub const PACKET_TYPE_ACCEPT: u8 = 2;
pub const PACKET_TYPE_REFUSE: u8 = 4;
pub const PACKET_TYPE_REDIRECT: u8 = 5;
pub const PACKET_TYPE_DATA: u8 = 6;
pub const PACKET_TYPE_RESEND: u8 = 11;
pub const PACKET_TYPE_MARKER: u8 = 12;
pub const PACKET_TYPE_CONTROL: u8 = 14;

pub const PACKET_FLAG_REDIRECT: u8 = 0x04;
pub const PACKET_FLAG_TLS_RENEGOTIATE: u8 = 0x08;

pub const DATA_FLAGS_END_OF_RESPONSE: u16 = 0x2000;
pub const DATA_FLAGS_EOF: u16 = 0x0040;

pub const MARKER_TYPE_BREAK: u8 = 1;
pub const MARKER_TYPE_RESET: u8 = 2;
pub const MARKER_TYPE_INTERRUPT: u8 = 3;
pub const MARKER_PAYLOAD_PREFIX: [u8; 2] = [1, 0];

pub const CONTROL_TYPE_INBAND_NOTIFICATION: u16 = 8;
pub const CONTROL_TYPE_RESET_OOB: u16 = 9;

pub const VERSION_DESIRED: u16 = 319;
pub const VERSION_MINIMUM: u16 = 300;
pub const VERSION_MIN_ACCEPTED: u16 = 315;
pub const VERSION_MIN_OOB_CHECK: u16 = 318;
pub const VERSION_MIN_END_OF_RESPONSE: u16 = 319;

pub const GSO_DONT_CARE: u16 = 0x0001;
pub const GSO_CAN_RECV_ATTENTION: u16 = 0x0400;
pub const CONNECT_FLAGS_CHECK_OOB: u32 = 0x0000_0001;
pub const ACCEPT_FLAG_CHECK_OOB: u32 = 0x0000_0001;
pub const NSI_NA_REQUIRED: u8 = 0x10;
pub const NSI_NA_DISABLED: u8 = 0x04;
pub const NSI_SUPPORT_SECURITY_RENEG: u8 = 0x80;
pub const PROTOCOL_CHARACTERISTICS: u16 = 0x4f98;
pub const CONNECT_DATA_OFFSET: u16 = 74;
pub const MAX_CONNECT_DATA_INLINE: usize = 230;
pub const LINE_TURNAROUND: u16 = 0;
pub const VALUE_OF_ONE: u16 = 1;

pub const ACCEPT_FLAG_FAST_AUTH: u32 = 0x1000_0000;
pub const ACCEPT_FLAG_HAS_END_OF_RESPONSE: u32 = 0x0200_0000;

pub const MSG_TYPE_PROTOCOL: u8 = 1;
pub const MSG_TYPE_DATA_TYPES: u8 = 2;
pub const MSG_TYPE_FUNCTION: u8 = 3;
pub const MSG_TYPE_ERROR: u8 = 4;
pub const MSG_TYPE_ROW_HEADER: u8 = 6;
pub const MSG_TYPE_ROW_DATA: u8 = 7;
pub const MSG_TYPE_PARAMETER: u8 = 8;
pub const MSG_TYPE_STATUS: u8 = 9;
pub const MSG_TYPE_IO_VECTOR: u8 = 11;
pub const MSG_TYPE_WARNING: u8 = 15;
pub const MSG_TYPE_DESCRIBE_INFO: u8 = 16;
pub const MSG_TYPE_PIGGYBACK: u8 = 17;
pub const MSG_TYPE_FLUSH_OUT_BINDS: u8 = 19;
pub const MSG_TYPE_BIT_VECTOR: u8 = 21;
pub const MSG_TYPE_SERVER_SIDE_PIGGYBACK: u8 = 23;
pub const MSG_TYPE_IMPLICIT_RESULTSET: u8 = 27;
pub const MSG_TYPE_RENEGOTIATE: u8 = 28;
pub const MSG_TYPE_END_OF_RESPONSE: u8 = 29;
pub const MSG_TYPE_TOKEN: u8 = 33;

pub const FUNC_AUTH_PHASE_ONE: u8 = 118;
pub const FUNC_AUTH_PHASE_TWO: u8 = 115;
pub const FUNC_CLOSE_CURSORS: u8 = 105;
pub const FUNC_COMMIT: u8 = 14;
pub const FUNC_EXECUTE: u8 = 94;
pub const FUNC_FETCH: u8 = 5;
pub const FUNC_LOGOFF: u8 = 9;
pub const FUNC_PING: u8 = 147;
pub const FUNC_ROLLBACK: u8 = 15;

pub const PROTOCOL_MESSAGE_VERSION: u8 = 6;
pub const PROTOCOL_ARRAY_TERMINATOR: u8 = 0;
pub const DRIVER_NAME: &str = "relate-oracle";

pub const KEYWORD_NUM_CURRENT_SCHEMA: u16 = 168;
pub const KEYWORD_NUM_EDITION: u16 = 172;

pub const BIND_USE_INDICATORS: u8 = 0x01;
pub const BIND_DIR_INPUT: u8 = 32;

pub const EXEC_OPTION_PARSE: u32 = 0x01;
pub const EXEC_OPTION_BIND: u32 = 0x08;
pub const EXEC_OPTION_DEFINE: u32 = 0x10;
pub const EXEC_OPTION_EXECUTE: u32 = 0x20;
pub const EXEC_OPTION_FETCH: u32 = 0x40;
pub const EXEC_OPTION_PLSQL_BIND: u32 = 0x400;
pub const EXEC_OPTION_NOT_PLSQL: u32 = 0x8000;
pub const EXEC_FLAGS_IMPLICIT_RESULTSET: u32 = 0x8000;
pub const EXEC_OPTION_BATCH_ERRORS: u32 = 0x8_0000;
pub const EXEC_FLAGS_DML_ROWCOUNTS: u32 = 0x4000;
pub const EXEC_AL8I4_LENGTH: u32 = 13;

pub const SERVER_PIGGYBACK_QUERY_CACHE_INVALIDATION: u8 = 1;
pub const SERVER_PIGGYBACK_OS_PID_MTS: u8 = 2;
pub const SERVER_PIGGYBACK_TRACE_EVENT: u8 = 3;
pub const SERVER_PIGGYBACK_SESS_RET: u8 = 4;
pub const SERVER_PIGGYBACK_SYNC: u8 = 5;
pub const SERVER_PIGGYBACK_LTXID: u8 = 7;
pub const SERVER_PIGGYBACK_AC_REPLAY_CONTEXT: u8 = 8;
pub const SERVER_PIGGYBACK_EXT_SYNC: u8 = 9;
pub const SERVER_PIGGYBACK_SESS_SIGNATURE: u8 = 10;

pub const AUTH_MODE_LOGON: u32 = 0x0000_0001;
pub const AUTH_MODE_SYSDBA: u32 = 0x0000_0020;
pub const AUTH_MODE_SYSOPER: u32 = 0x0000_0040;
pub const AUTH_MODE_WITH_PASSWORD: u32 = 0x0000_0100;

pub const CHARSET_ID_UTF8: u16 = 871;
pub const CHARSET_ID_AL32UTF8: u16 = 873;
pub const CHARSET_ID_AL16UTF16: u16 = 2000;
pub const ENCODING_MULTI_BYTE: u8 = 0x01;
pub const ENCODING_CONV_LENGTH: u8 = 0x02;

pub const CCAP_SQL_VERSION: usize = 0;
pub const CCAP_LOGON_TYPES: usize = 4;
pub const CCAP_FEATURE_BACKPORT: usize = 5;
pub const CCAP_FIELD_VERSION: usize = 7;
pub const CCAP_SERVER_DEFINE_CONV: usize = 8;
pub const CCAP_DEQUEUE_WITH_SELECTOR: usize = 9;
pub const CCAP_TTC1: usize = 15;
pub const CCAP_OCI1: usize = 16;
pub const CCAP_TDS_VERSION: usize = 17;
pub const CCAP_RPC_VERSION: usize = 18;
pub const CCAP_RPC_SIG: usize = 19;
pub const CCAP_DBF_VERSION: usize = 21;
pub const CCAP_LOB: usize = 23;
pub const CCAP_TTC2: usize = 26;
pub const CCAP_UB2_DTY: usize = 27;
pub const CCAP_OCI2: usize = 31;
pub const CCAP_CLIENT_FN: usize = 34;
pub const CCAP_OCI3: usize = 35;
pub const CCAP_TTC3: usize = 37;
pub const CCAP_SESS_SIGNATURE_VERSION: usize = 39;
pub const CCAP_TTC4: usize = 40;
pub const CCAP_LOB2: usize = 42;
pub const CCAP_TTC5: usize = 44;
pub const CCAP_VECTOR_FEATURES: usize = 52;
pub const CCAP_TTC6: usize = 54;
pub const CCAP_MAX: usize = 55;

pub const CCAP_SQL_VERSION_MAX: u8 = 6;
pub const CCAP_FIELD_VERSION_12_2: u8 = 8;
pub const CCAP_FIELD_VERSION_12_2_EXT1: u8 = 9;
pub const CCAP_FIELD_VERSION_18_1_EXT_1: u8 = 11;
pub const CCAP_FIELD_VERSION_20_1: u8 = 14;
pub const CCAP_FIELD_VERSION_23_1: u8 = 17;
pub const CCAP_FIELD_VERSION_23_1_EXT_1: u8 = 18;
pub const CCAP_FIELD_VERSION_23_1_EXT_3: u8 = 20;
pub const CCAP_FIELD_VERSION_23_4: u8 = 24;
pub const CCAP_FIELD_VERSION_MAX: u8 = 24;
pub const CCAP_O5LOGON: u8 = 8;
pub const CCAP_O5LOGON_NP: u8 = 2;
pub const CCAP_O7LOGON: u8 = 32;
pub const CCAP_O8LOGON_LONG_IDENTIFIER: u8 = 64;
pub const CCAP_O9LOGON_LONG_PASSWORD: u8 = 0x80;
pub const CCAP_CTB_IMPLICIT_POOL: u8 = 0x08;
pub const CCAP_CTB_OAUTH_MSG_ON_ERR: u8 = 0x10;
pub const CCAP_END_OF_CALL_STATUS: u8 = 0x01;
pub const CCAP_IND_RCD: u8 = 0x08;
pub const CCAP_FAST_BVEC: u8 = 0x20;
pub const CCAP_FAST_SESSION_PROPAGATE: u8 = 0x10;
pub const CCAP_APP_CTX_PIGGYBACK: u8 = 0x80;
pub const CCAP_TDS_VERSION_MAX: u8 = 3;
pub const CCAP_RPC_VERSION_MAX: u8 = 7;
pub const CCAP_RPC_SIG_VALUE: u8 = 3;
pub const CCAP_DBF_VERSION_MAX: u8 = 1;
pub const CCAP_LTXID: u8 = 0x08;
pub const CCAP_IMPLICIT_RESULTS: u8 = 0x10;
pub const CCAP_BIG_CHUNK_CLR: u8 = 0x20;
pub const CCAP_KEEP_OUT_ORDER: u8 = 0x80;
pub const CCAP_LOB_UB8_SIZE: u8 = 0x01;
pub const CCAP_LOB_ENCS: u8 = 0x02;
pub const CCAP_LOB_PREFETCH_DATA: u8 = 0x04;
pub const CCAP_LOB_TEMP_SIZE: u8 = 0x08;
pub const CCAP_LOB_PREFETCH_LENGTH: u8 = 0x40;
pub const CCAP_LOB_12C: u8 = 0x80;
pub const CCAP_LOB2_QUASI: u8 = 0x01;
pub const CCAP_LOB2_2GB_PREFETCH: u8 = 0x04;
pub const CCAP_DRCP: u8 = 0x10;
pub const CCAP_ZLNP: u8 = 0x04;
pub const CCAP_FAST_RENEGOTIATION: u8 = 0x02;
pub const CCAP_INBAND_NOTIFICATION: u8 = 0x04;
pub const CCAP_EXPLICIT_BOUNDARY: u8 = 0x40;
pub const CCAP_END_OF_RESPONSE: u8 = 0x20;
pub const CCAP_CLIENT_FN_MAX: u8 = 12;
pub const CCAP_VECTOR_SUPPORT: u8 = 0x08;
pub const CCAP_TOKEN_SUPPORTED: u8 = 0x02;
pub const CCAP_VECTOR_FEATURE_BINARY: u8 = 0x01;
pub const CCAP_VECTOR_FEATURE_SPARSE: u8 = 0x02;
pub const CCAP_OCI3_OCSSYNC: u8 = 0x20;

pub const RCAP_COMPAT: usize = 0;
pub const RCAP_TTC: usize = 6;
pub const RCAP_MAX: usize = 13;
pub const RCAP_COMPAT_81: u8 = 2;
pub const RCAP_TTC_ZERO_COPY: u8 = 0x01;
pub const RCAP_TTC_32K: u8 = 0x04;

pub const MAX_STRING_SIZE_EXTENDED: u32 = 32767;
pub const MAX_STRING_SIZE_STANDARD: u32 = 4000;

pub const VERIFIER_TYPE_11G_1: u32 = 0xb152;
pub const VERIFIER_TYPE_11G_2: u32 = 0x1b25;
pub const VERIFIER_TYPE_12C: u32 = 0x4815;

pub const UDS_FLAGS_IS_JSON: u32 = 0x0000_0100;
pub const UDS_FLAGS_IS_OSON: u32 = 0x0000_0800;

pub const EOCS_FLAGS_TXN_IN_PROGRESS: u32 = 0x0000_0002;

pub const ERR_INCONSISTENT_DATA_TYPES: u32 = 932;
pub const ERR_VAR_NOT_IN_SELECT_LIST: u32 = 1007;
pub const ERR_NO_DATA_FOUND: u32 = 1403;
pub const ERR_COLUMN_TRUNCATED: u32 = 1406;
pub const ERR_INVALID_SERVICE_NAME: u32 = 12514;
pub const ERR_INVALID_SID: u32 = 12505;
pub const ERR_SESSION_SHUTDOWN: u32 = 12572;
pub const ERR_INBAND_MESSAGE: u32 = 12573;
pub const ERR_ARRAY_DML_ERRORS: u32 = 24381;
pub const ERR_INVALID_CURSOR: u32 = 1001;
pub const ERR_CURSOR_NOT_PARSED: u32 = 1003;
pub const ERR_PACKAGE_STATE_DISCARDED: u32 = 4068;

pub const LONG_LENGTH_INDICATOR: u8 = 254;
pub const NULL_LENGTH_INDICATOR: u8 = 255;
pub const MAX_SHORT_LENGTH: usize = 252;
pub const CHUNK_SIZE: usize = 32767;
pub const MAX_LONG_LENGTH: u32 = 0x7fff_ffff;
pub const ESCAPE_CHAR: u8 = 253;
pub const MAX_UROWID_LENGTH: u32 = 5267;
pub const MAX_ROWID_LENGTH: usize = 18;
pub const MAX_BATCH_ERRORS: u32 = 65535;
pub const MAX_COLUMNS: u32 = 1000;
pub const MAX_KEY_VALUE_PAIRS: u16 = 1024;

pub const ORA_TYPE_VARCHAR: u8 = 1;
pub const ORA_TYPE_NUMBER: u8 = 2;
pub const ORA_TYPE_BINARY_INTEGER: u8 = 3;
pub const ORA_TYPE_LONG: u8 = 8;
pub const ORA_TYPE_ROWID: u8 = 11;
pub const ORA_TYPE_DATE: u8 = 12;
pub const ORA_TYPE_RAW: u8 = 23;
pub const ORA_TYPE_LONG_RAW: u8 = 24;
pub const ORA_TYPE_CHAR: u8 = 96;
pub const ORA_TYPE_BINARY_FLOAT: u8 = 100;
pub const ORA_TYPE_BINARY_DOUBLE: u8 = 101;
pub const ORA_TYPE_CURSOR: u8 = 102;
pub const ORA_TYPE_OBJECT: u8 = 109;
pub const ORA_TYPE_CLOB: u8 = 112;
pub const ORA_TYPE_BLOB: u8 = 113;
pub const ORA_TYPE_BFILE: u8 = 114;
pub const ORA_TYPE_JSON: u8 = 119;
pub const ORA_TYPE_VECTOR: u8 = 127;
pub const ORA_TYPE_TIMESTAMP: u8 = 180;
pub const ORA_TYPE_TIMESTAMP_TZ: u8 = 181;
pub const ORA_TYPE_INTERVAL_YM: u8 = 182;
pub const ORA_TYPE_INTERVAL_DS: u8 = 183;
pub const ORA_TYPE_UROWID: u8 = 208;
pub const ORA_TYPE_TIMESTAMP_LTZ: u8 = 231;
pub const ORA_TYPE_BOOLEAN: u8 = 252;

pub const CS_FORM_IMPLICIT: u8 = 1;
pub const CS_FORM_NCHAR: u8 = 2;

pub const TYPE_SIZE_NUMBER: u32 = 22;
pub const TYPE_SIZE_BINARY_DOUBLE: u32 = 8;
pub const TYPE_SIZE_BINARY_FLOAT: u32 = 4;
pub const TYPE_SIZE_BOOLEAN: u32 = 4;
pub const TYPE_SIZE_DATE: u32 = 7;
pub const TYPE_SIZE_TIMESTAMP: u32 = 11;
pub const TYPE_SIZE_TIMESTAMP_TZ: u32 = 13;
pub const TYPE_SIZE_INTERVAL_DS: u32 = 11;
pub const TYPE_SIZE_INTERVAL_YM: u32 = 5;

pub const CURSOR_NULL_PREFIX: u8 = 1;
pub const TYPE_SIZE_CURSOR: u32 = 4;
pub const FUNC_LOB_OP: u8 = 96;
pub const MSG_TYPE_LOB_DATA: u8 = 14;
pub const LOB_OP_GET_LENGTH: u32 = 0x0001;
pub const LOB_OP_READ: u32 = 0x0002;
pub const LOB_OP_TRIM: u32 = 0x0020;
pub const LOB_OP_WRITE: u32 = 0x0040;
pub const LOB_OP_GET_CHUNK_SIZE: u32 = 0x4000;
pub const LOB_OP_FREE_TEMP: u32 = 0x0111;
pub const LOB_LOC_OFFSET_FLAG_1: usize = 4;
pub const LOB_LOC_OFFSET_FLAG_3: usize = 6;
pub const LOB_LOC_OFFSET_FLAG_4: usize = 7;
pub const LOB_LOC_FLAGS_ABSTRACT: u8 = 0x40;
pub const LOB_LOC_FLAGS_VAR_LENGTH_CHARSET: u8 = 0x80;
pub const LOB_LOC_FLAGS_TEMP: u8 = 0x01;
pub const LOB_LOC_FLAGS_LITTLE_ENDIAN: u8 = 0x40;
pub const TYPE_SIZE_LOB_LOCATOR: u32 = 112;
pub const ERR_USER_CANCELLED: u32 = 1013;
pub const JSON_MAX_LENGTH: u32 = 32 * 1024 * 1024;
pub const VECTOR_MAX_LENGTH: u32 = 1024 * 1024;
pub const MSG_TYPE_ONEWAY_FUNCTION: u8 = 26;
pub const FUNC_SESSION_RELEASE: u8 = 163;
pub const DRCP_RELEASE_NORMAL: u32 = 0;
