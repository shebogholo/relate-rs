use super::constants::*;

pub const INITIAL_SDU: u32 = 8192;

#[derive(Debug, Clone)]
pub struct Capabilities {
    pub protocol_version: u16,
    pub ttc_field_version: u8,
    pub charset_id: u16,
    pub ncharset_id: u16,
    pub compile_caps: [u8; CCAP_MAX],
    pub runtime_caps: [u8; RCAP_MAX],
    pub max_string_size: u32,
    pub supports_end_of_response: bool,
    pub supports_fast_auth: bool,
    pub supports_oob: bool,
    pub supports_oob_check: bool,
    pub sdu: u32,
    pub max_value_size: usize,
}

impl Default for Capabilities {
    fn default() -> Self {
        Self::new()
    }
}

impl Capabilities {
    pub fn new() -> Self {
        Self {
            protocol_version: 0,
            ttc_field_version: CCAP_FIELD_VERSION_MAX,
            charset_id: 0,
            ncharset_id: 0,
            compile_caps: initial_compile_caps(),
            runtime_caps: initial_runtime_caps(),
            max_string_size: MAX_STRING_SIZE_STANDARD,
            supports_end_of_response: false,
            supports_fast_auth: false,
            supports_oob: false,
            supports_oob_check: false,
            sdu: INITIAL_SDU,
            max_value_size: super::buffer::DEFAULT_MAX_VALUE_SIZE,
        }
    }

    pub fn adjust_for_accept(
        &mut self,
        accept: &super::connect::Accept,
        client_supports_oob: bool,
    ) {
        let protocol_version = accept.protocol_version;
        let flags = accept.flags;
        self.protocol_version = protocol_version;
        self.sdu = accept.sdu;
        self.supports_oob = client_supports_oob && accept.options & GSO_CAN_RECV_ATTENTION != 0;
        self.supports_oob_check = flags & ACCEPT_FLAG_CHECK_OOB != 0;
        self.supports_fast_auth = flags & ACCEPT_FLAG_FAST_AUTH != 0;
        if protocol_version >= VERSION_MIN_END_OF_RESPONSE
            && flags & ACCEPT_FLAG_HAS_END_OF_RESPONSE != 0
        {
            self.compile_caps[CCAP_TTC4] |= CCAP_END_OF_RESPONSE;
            self.supports_end_of_response = true;
        }
    }

    pub fn adjust_for_server_compile_caps(&mut self, server_caps: &[u8]) {
        if let Some(server_version) = server_caps.get(CCAP_FIELD_VERSION).copied() {
            if server_version < self.ttc_field_version {
                self.ttc_field_version = server_version;
                self.compile_caps[CCAP_FIELD_VERSION] = server_version;
            }
        }
    }

    pub fn adjust_for_server_runtime_caps(&mut self, server_caps: &[u8]) {
        let supports_32k = server_caps
            .get(RCAP_TTC)
            .is_some_and(|flags| flags & RCAP_TTC_32K != 0);
        self.max_string_size = if supports_32k {
            MAX_STRING_SIZE_EXTENDED
        } else {
            MAX_STRING_SIZE_STANDARD
        };
    }

    pub fn has_field_version(&self, version: u8) -> bool {
        self.ttc_field_version >= version
    }

    pub fn supports_boolean(&self) -> bool {
        self.has_field_version(CCAP_FIELD_VERSION_23_1)
    }
}

fn initial_compile_caps() -> [u8; CCAP_MAX] {
    let mut caps = [0u8; CCAP_MAX];
    caps[CCAP_SQL_VERSION] = CCAP_SQL_VERSION_MAX;
    caps[CCAP_LOGON_TYPES] = CCAP_O5LOGON
        | CCAP_O5LOGON_NP
        | CCAP_O7LOGON
        | CCAP_O8LOGON_LONG_IDENTIFIER
        | CCAP_O9LOGON_LONG_PASSWORD;
    caps[CCAP_FEATURE_BACKPORT] = CCAP_CTB_IMPLICIT_POOL | CCAP_CTB_OAUTH_MSG_ON_ERR;
    caps[CCAP_FIELD_VERSION] = CCAP_FIELD_VERSION_MAX;
    caps[CCAP_SERVER_DEFINE_CONV] = 1;
    caps[CCAP_DEQUEUE_WITH_SELECTOR] = 1;
    caps[CCAP_TTC1] = CCAP_FAST_BVEC | CCAP_END_OF_CALL_STATUS | CCAP_IND_RCD;
    caps[CCAP_OCI1] = CCAP_FAST_SESSION_PROPAGATE | CCAP_APP_CTX_PIGGYBACK;
    caps[CCAP_TDS_VERSION] = CCAP_TDS_VERSION_MAX;
    caps[CCAP_RPC_VERSION] = CCAP_RPC_VERSION_MAX;
    caps[CCAP_RPC_SIG] = CCAP_RPC_SIG_VALUE;
    caps[CCAP_DBF_VERSION] = CCAP_DBF_VERSION_MAX;
    caps[CCAP_LOB] = CCAP_LOB_UB8_SIZE
        | CCAP_LOB_ENCS
        | CCAP_LOB_PREFETCH_LENGTH
        | CCAP_LOB_TEMP_SIZE
        | CCAP_LOB_12C
        | CCAP_LOB_PREFETCH_DATA;
    caps[CCAP_UB2_DTY] = 1;
    caps[CCAP_LOB2] = CCAP_LOB2_QUASI | CCAP_LOB2_2GB_PREFETCH;
    caps[CCAP_TTC3] = CCAP_IMPLICIT_RESULTS | CCAP_BIG_CHUNK_CLR | CCAP_KEEP_OUT_ORDER | CCAP_LTXID;
    caps[CCAP_TTC2] = CCAP_ZLNP;
    caps[CCAP_OCI2] = CCAP_DRCP;
    caps[CCAP_CLIENT_FN] = CCAP_CLIENT_FN_MAX;
    caps[CCAP_SESS_SIGNATURE_VERSION] = CCAP_FIELD_VERSION_12_2;
    caps[CCAP_TTC4] = CCAP_INBAND_NOTIFICATION | CCAP_EXPLICIT_BOUNDARY | CCAP_FAST_RENEGOTIATION;
    caps[CCAP_TTC5] = CCAP_VECTOR_SUPPORT | CCAP_TOKEN_SUPPORTED;
    caps[CCAP_VECTOR_FEATURES] = CCAP_VECTOR_FEATURE_BINARY | CCAP_VECTOR_FEATURE_SPARSE;
    caps[CCAP_OCI3] = CCAP_OCI3_OCSSYNC;
    caps
}

fn initial_runtime_caps() -> [u8; RCAP_MAX] {
    let mut caps = [0u8; RCAP_MAX];
    caps[RCAP_COMPAT] = RCAP_COMPAT_81;
    caps[RCAP_TTC] = RCAP_TTC_ZERO_COPY | RCAP_TTC_32K;
    caps
}
