#[cfg(test)]
mod tests;

use std::fmt;
use std::future::Future;
use std::time::Duration;

use crate::error::{Error, REPLY_FAILURE_REASON_ROOM_NOT_JOINED};
use crate::types::{ReplyState, ReplyStatusSnapshot};

pub const REPLY_ADMISSION_RETENTION: Duration = Duration::from_hours(168);
pub const REPLY_REPLAY_HORIZON_MARGIN: Duration = Duration::from_hours(24);
pub const REPLY_AUTOMATIC_REPLAY_HORIZON: Duration =
    REPLY_ADMISSION_RETENTION.saturating_sub(REPLY_REPLAY_HORIZON_MARGIN);
pub const REPLY_REISSUE_MAX_GENERATIONS: u32 = 2;

const REISSUE_SUFFIX_PREFIX: &str = ":r";

#[derive(Clone, Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ReissueError {
    #[error("iris: reply reissue base clientRequestId is empty")]
    EmptyBase,
    #[error(
        "iris: reply reissue generation out of range: generation={generation} max={REPLY_REISSUE_MAX_GENERATIONS}"
    )]
    GenerationOutOfRange { generation: u32 },
    #[error("iris: reply reissue base already carries a reissue suffix: base={base:?}")]
    BaseAlreadyReissued { base: String },
    #[error("iris: validate reissued clientRequestId: {0}")]
    InvalidCandidate(Error),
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
    crate::receipt::validate_client_request_id(&candidate)
        .map_err(ReissueError::InvalidCandidate)?;
    Ok(candidate)
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ReissueFailure<E, D> {
    #[error("iris: reply send failed at reissue generation {generation}: {error}")]
    Rejected { generation: u32, error: E },
    #[error("iris: reply reissue generations exhausted: {error}")]
    Exhausted { error: E },
    #[error("iris: derive reissued clientRequestId generation={generation}: {error}")]
    Underivable {
        generation: u32,
        conflict: E,
        error: D,
    },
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
    let base = base.trim();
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
#[non_exhaustive]
pub enum ReplyStatusClass {
    Pending,
    HandoffCompleted,
    Failed,
    OutcomeUnknown,
    Unknown,
}

impl ReplyStatusClass {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::HandoffCompleted => "handoff_completed",
            Self::Failed => "failed",
            Self::OutcomeUnknown => "outcome_unknown",
            Self::Unknown => "unknown",
        }
    }
}

impl fmt::Display for ReplyStatusClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl ReplyState {
    pub const fn is_pending(&self) -> bool {
        matches!(classify_reply_status(self), ReplyStatusClass::Pending)
    }
}

pub const fn classify_reply_status(state: &ReplyState) -> ReplyStatusClass {
    match state {
        ReplyState::Queued | ReplyState::Preparing | ReplyState::Prepared | ReplyState::Sending => {
            ReplyStatusClass::Pending
        }
        ReplyState::OutcomeUnknown => ReplyStatusClass::OutcomeUnknown,
        ReplyState::HandoffCompleted => ReplyStatusClass::HandoffCompleted,
        ReplyState::Failed => ReplyStatusClass::Failed,
        ReplyState::Unknown(_) => ReplyStatusClass::Unknown,
    }
}

pub fn reply_status_room_not_joined(snapshot: &ReplyStatusSnapshot) -> bool {
    snapshot.state == ReplyState::Failed
        && snapshot.reason.as_deref() == Some(REPLY_FAILURE_REASON_ROOM_NOT_JOINED)
}
