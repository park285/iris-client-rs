use serde::{Deserialize, Serialize};

use crate::error::{Error, ErrorKind};
use crate::json::nullable;

const CLIENT_REQUEST_ID_MIN: usize = 8;
const CLIENT_REQUEST_ID_MAX: usize = 160;
const PATH_SEGMENT_MAX: usize = 160;

const fn request_id_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-')
}

pub fn validate_client_request_id(id: &str) -> Result<(), Error> {
    let id = id.trim();
    let valid = (CLIENT_REQUEST_ID_MIN..=CLIENT_REQUEST_ID_MAX).contains(&id.len())
        && id.bytes().all(request_id_byte);
    if valid {
        return Ok(());
    }
    Err(Error::invalid_input(
        "iris: clientRequestId must be 8..160 ASCII bytes using [A-Za-z0-9._:-]",
    ))
}

pub fn safe_path_segment<'a>(label: &str, value: &'a str) -> Result<&'a str, Error> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(Error::invalid_input(format!(
            "iris: {label} must not be blank"
        )));
    }
    if trimmed.len() > PATH_SEGMENT_MAX {
        return Err(Error::invalid_input(format!(
            "iris: {label} must be <= {PATH_SEGMENT_MAX} ASCII bytes"
        )));
    }
    if trimmed == "." || trimmed == ".." {
        return Err(Error::invalid_input(format!(
            "iris: {label} must not be a dot segment"
        )));
    }
    if !trimmed.bytes().all(request_id_byte) {
        return Err(Error::invalid_input(format!(
            "iris: {label} must use only [A-Za-z0-9._:-]"
        )));
    }
    Ok(trimmed)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ClientRequestId(String);

impl ClientRequestId {
    pub fn new(value: impl Into<String>) -> Result<Self, Error> {
        let value: String = value.into();
        validate_client_request_id(&value)?;
        let trimmed = value.trim();
        Ok(Self(if trimmed.len() == value.len() {
            value
        } else {
            trimmed.to_owned()
        }))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

impl std::ops::Deref for ClientRequestId {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        self.as_str()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RequestId(String);

impl RequestId {
    pub fn new(value: impl Into<String>) -> Result<Self, Error> {
        let value = value.into();
        if safe_path_segment("request ID", &value)? != value {
            return Err(Error::invalid_input(
                "iris: request ID has surrounding whitespace",
            ));
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

impl AsRef<str> for RequestId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct ReplyAcceptedResponse {
    pub success: bool,
    #[serde(default, deserialize_with = "nullable")]
    pub delivery: String,
    pub request_id: String,
    #[serde(default, deserialize_with = "nullable")]
    pub room: String,
    #[serde(rename = "type", default, deserialize_with = "nullable")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duplicate: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplyReceipt {
    request_id: RequestId,
    duplicate: bool,
}

impl ReplyReceipt {
    pub fn from_response(
        status: u16,
        response: ReplyAcceptedResponse,
        room: &str,
        kind: &str,
    ) -> Result<Self, Error> {
        let invalid = |field| Error::from_kind(ErrorKind::InvalidReplyReceipt(field));
        if status != 202 {
            return Err(invalid("HTTP status"));
        }
        if !response.success || response.delivery != "queued" {
            return Err(invalid("admission"));
        }
        if response.room.is_empty() || response.room != room {
            return Err(invalid("room"));
        }
        if response.kind.is_empty() || response.kind != kind {
            return Err(invalid("type"));
        }
        Ok(Self {
            request_id: RequestId::new(response.request_id).map_err(|_| invalid("requestId"))?,
            duplicate: response.duplicate.unwrap_or(false),
        })
    }

    pub const fn request_id(&self) -> &RequestId {
        &self.request_id
    }

    pub fn into_request_id(self) -> RequestId {
        self.request_id
    }

    pub const fn duplicate(&self) -> bool {
        self.duplicate
    }
}
