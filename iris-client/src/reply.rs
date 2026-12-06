#[cfg(test)]
mod tests;

use std::fmt;
use std::future::Future;
use std::time::Duration;

use crate::error::Error;
use crate::types::ReplyStatusSnapshot;

pub const REPLY_ADMISSION_RETENTION: Duration = Duration::from_hours(168);
pub const REPLY_REPLAY_HORIZON_MARGIN: Duration = Duration::from_hours(24);
pub const REPLY_AUTOMATIC_REPLAY_HORIZON: Duration =
    REPLY_ADMISSION_RETENTION.saturating_sub(REPLY_REPLAY_HORIZON_MARGIN);
pub const REPLY_REISSUE_MAX_GENERATIONS: u32 = 2;
pub const REPLY_FAILURE_REASON_ROOM_NOT_JOINED: &str = "room_not_joined";

const REISSUE_SUFFIX_PREFIX: &str = ":r";

#[derive(Clone, Debug)]
pub enum ReissueError {
    EmptyBase,
    GenerationOutOfRange { generation: u32 },
    BaseAlreadyReissued { base: String },
    InvalidCandidate(Error),
}

impl fmt::Display for ReissueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyBase => f.write_str("iris: reply reissue base clientRequestId is empty"),
            Self::GenerationOutOfRange { generation } => write!(
                f,
                "iris: reply reissue generation out of range: generation={generation} max={REPLY_REISSUE_MAX_GENERATIONS}"
            ),
            Self::BaseAlreadyReissued { base } => write!(
                f,
                "iris: reply reissue base already carries a reissue suffix: base={base:?}"
            ),
            Self::InvalidCandidate(error) => {
                write!(f, "iris: validate reissued clientRequestId: {error}")
            }
        }
    }
}

impl std::error::Error for ReissueError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidCandidate(error) => Some(error),
            _ => None,
        }
    }
}

fn has_reissue_suffix(base: &str) -> bool {
    base.rsplit_once(REISSUE_SUFFIX_PREFIX)
        .is_some_and(|(_, digits)| {
            !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
        })
}

pub fn reissued_client_request_id(base: &str, generation: u32) -> Result<String, ReissueError> {
    let base = base.trim();
    if base.is_empty() {
        return Err(ReissueError::EmptyBase);
    }
    if generation == 0 || generation > REPLY_REISSUE_MAX_GENERATIONS {
        return Err(ReissueError::GenerationOutOfRange { generation });
    }
    if has_reissue_suffix(base) {
        return Err(ReissueError::BaseAlreadyReissued {
            base: base.to_owned(),
        });
    }
    let candidate = format!("{base}{REISSUE_SUFFIX_PREFIX}{generation}");
    crate::client::validate_client_request_id(&candidate)
        .map_err(ReissueError::InvalidCandidate)?;
    Ok(candidate)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReissueFailure<E, D> {
    Rejected {
        generation: u32,
        error: E,
    },
    Exhausted {
        error: E,
    },
    Underivable {
        generation: u32,
        conflict: E,
        error: D,
    },
}

impl<E: fmt::Display, D: fmt::Display> fmt::Display for ReissueFailure<E, D> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rejected { generation, error } => {
                write!(
                    f,
                    "iris: reply send failed at reissue generation {generation}: {error}"
                )
            }
            Self::Exhausted { error } => {
                write!(f, "iris: reply reissue generations exhausted: {error}")
            }
            Self::Underivable {
                generation, error, ..
            } => write!(
                f,
                "iris: derive reissued clientRequestId generation={generation}: {error}"
            ),
        }
    }
}

impl<E, D> std::error::Error for ReissueFailure<E, D>
where
    E: std::error::Error + 'static,
    D: std::error::Error + 'static,
{
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Rejected { error, .. } | Self::Exhausted { error } => Some(error),
            Self::Underivable { error, .. } => Some(error),
        }
    }
}

pub async fn send_with_reissue<T, E, D, Fut>(
    base: &str,
    derive: impl Fn(&str, u32) -> Result<String, D>,
    is_pre_handoff_conflict: impl Fn(&E) -> bool,
    mut send: impl FnMut(String, u32) -> Fut,
) -> Result<T, ReissueFailure<E, D>>
where
    Fut: Future<Output = Result<T, E>>,
{
    let mut client_request_id = base.to_owned();
    let mut generation = 0;
    loop {
        let error = match send(client_request_id, generation).await {
            Ok(accepted) => return Ok(accepted),
            Err(error) => error,
        };
        if !is_pre_handoff_conflict(&error) {
            return Err(ReissueFailure::Rejected { generation, error });
        }
        if generation == REPLY_REISSUE_MAX_GENERATIONS {
            return Err(ReissueFailure::Exhausted { error });
        }
        generation += 1;
        client_request_id = match derive(base, generation) {
            Ok(next) => next,
            Err(derive_error) => {
                return Err(ReissueFailure::Underivable {
                    generation,
                    conflict: error,
                    error: derive_error,
                });
            }
        };
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReplyStatusClass {
    Pending,
    HandoffCompleted,
    Failed,
    Unknown,
}

impl ReplyStatusClass {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::HandoffCompleted => "handoff_completed",
            Self::Failed => "failed",
            Self::Unknown => "outcome_unknown",
        }
    }
}

impl fmt::Display for ReplyStatusClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

pub fn classify_reply_status(state: &str) -> ReplyStatusClass {
    match state {
        "queued" | "preparing" | "prepared" | "sending" => ReplyStatusClass::Pending,
        "handoff_completed" => ReplyStatusClass::HandoffCompleted,
        "failed" => ReplyStatusClass::Failed,
        _ => ReplyStatusClass::Unknown,
    }
}

pub fn reply_status_room_not_joined(snapshot: &ReplyStatusSnapshot) -> bool {
    snapshot.state == ReplyStatusClass::Failed.as_str()
        && snapshot.reason.as_deref() == Some(REPLY_FAILURE_REASON_ROOM_NOT_JOINED)
}
