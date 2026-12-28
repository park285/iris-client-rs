use crate::client::{safe_path_segment, validate_client_request_id};
use crate::{Error, ErrorKind, ReplyAcceptedResponse};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ClientRequestId(String);

impl ClientRequestId {
    pub fn new(value: impl Into<String>) -> Result<Self, Error> {
        let mut value = value.into();
        validate_client_request_id(&value)?;
        if value.len() != value.trim().len() {
            value.truncate(value.trim_end().len());
            value.drain(..value.len() - value.trim_start().len());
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
