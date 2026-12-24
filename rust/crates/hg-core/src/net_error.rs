//! Transport error normalization compatible with `src/native/request-signal.js`.

pub fn network_failure(code: &str) -> Option<&'static str> {
    match code {
        "ENOTFOUND" | "EAI_AGAIN" => Some("DNS"),
        "ECONNRESET" | "ECONNREFUSED" | "EHOSTUNREACH" | "ENETUNREACH" | "EPIPE"
        | "ECONNABORTED" => Some("CONNECTION"),
        "CERT_HAS_EXPIRED"
        | "CERT_NOT_YET_VALID"
        | "DEPTH_ZERO_SELF_SIGNED_CERT"
        | "SELF_SIGNED_CERT_IN_CHAIN"
        | "UNABLE_TO_VERIFY_LEAF_SIGNATURE"
        | "UNABLE_TO_GET_ISSUER_CERT"
        | "UNABLE_TO_GET_ISSUER_CERT_LOCALLY"
        | "ERR_TLS_CERT_ALTNAME_INVALID"
        | "ERR_TLS_CERT_SIGNATURE_ALGORITHM_UNSUPPORTED"
        | "ERR_SSL_WRONG_VERSION_NUMBER"
        | "EPROTO" => Some("TLS"),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbortInfo {
    pub code: &'static str,
    pub message: &'static str,
}

pub fn abort_error(timeout: bool) -> AbortInfo {
    if timeout {
        AbortInfo {
            code: "ETIMEDOUT",
            message: "App 片源请求超时",
        }
    } else {
        AbortInfo {
            code: "ERR_CANCELED",
            message: "已取消 App 片源请求",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_transport_codes_and_abort_reasons() {
        assert_eq!(network_failure("ENOTFOUND"), Some("DNS"));
        assert_eq!(network_failure("ECONNRESET"), Some("CONNECTION"));
        assert_eq!(network_failure("CERT_HAS_EXPIRED"), Some("TLS"));
        assert_eq!(network_failure("EPERM"), None);
        assert_eq!(abort_error(true).code, "ETIMEDOUT");
        assert_eq!(abort_error(false).message, "已取消 App 片源请求");
    }
}
