use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EviSyncbackInstanceRequest {
    pub session_id: String,
    #[serde(default)]
    pub instance_id: Option<String>,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub parent_path: Vec<String>,
    pub name: String,
    #[serde(default)]
    pub old_name: Option<String>,
    pub class_name: String,
    #[serde(with = "serde_bytes")]
    pub model_contents: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EviRemoveInstanceRequest {
    pub session_id: String,
    #[serde(default)]
    pub instance_id: Option<String>,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub parent_path: Vec<String>,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EviLaunchClaimRequest {
    pub token: String,
    pub claim_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EviLaunchClaimResponse {
    pub ok: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EviSyncbackResponse {
    pub ok: bool,
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorResponse {
    pub kind: String,
    pub details: String,
}

impl ErrorResponse {
    pub fn bad_request(details: impl Into<String>) -> Self {
        Self {
            kind: "BadRequest".to_string(),
            details: details.into(),
        }
    }

    pub fn internal_error(details: impl Into<String>) -> Self {
        Self {
            kind: "InternalError".to_string(),
            details: details.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_response_msgpack_roundtrip() {
        let err = ErrorResponse::bad_request("invalid payload");
        let bytes = rmp_serde::to_vec_named(&err).expect("serialize msgpack");
        let decoded: ErrorResponse = rmp_serde::from_slice(&bytes).expect("deserialize msgpack");
        assert_eq!(decoded.kind, "BadRequest");
        assert_eq!(decoded.details, "invalid payload");
    }
}
