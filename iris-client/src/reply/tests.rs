use std::future::{Ready, ready};
use std::sync::Mutex;
use std::time::Duration;

use super::{
    REPLY_ADMISSION_RETENTION, REPLY_AUTOMATIC_REPLAY_HORIZON, REPLY_REISSUE_MAX_GENERATIONS,
    REPLY_REPLAY_HORIZON_MARGIN, ReissueError, ReissueFailure, ReplyStatusClass,
    classify_reply_status, reissued_client_request_id, reply_status_room_not_joined,
    send_with_reissue,
};
use crate::types::ReplyStatusSnapshot;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RetentionContract {
    #[serde(rename = "replyAdmissionRetentionMs")]
    admission_retention: u64,
    #[serde(rename = "replyReplayHorizonMarginMs")]
    replay_horizon_margin: u64,
    #[serde(rename = "replyAutomaticReplayHorizonMs")]
    automatic_replay_horizon: u64,
}

#[test]
fn admission_constants_match_iris_contract() {
    let contract: RetentionContract = serde_json::from_str(include_str!(
        "../../testdata/reply_admission_retention.json"
    ))
    .expect("contract parses");
    assert_eq!(
        REPLY_ADMISSION_RETENTION,
        Duration::from_millis(contract.admission_retention)
    );
    assert_eq!(
        REPLY_REPLAY_HORIZON_MARGIN,
        Duration::from_millis(contract.replay_horizon_margin)
    );
    assert_eq!(
        REPLY_AUTOMATIC_REPLAY_HORIZON,
        Duration::from_millis(contract.automatic_replay_horizon)
    );
}

#[test]
fn reissued_ids_append_bounded_generation_suffix() {
    assert_eq!(
        reissued_client_request_id("chatbotgo:abc123", 1).expect("valid"),
        "chatbotgo:abc123:r1"
    );
    assert_eq!(
        reissued_client_request_id("chatbotgo:abc123", REPLY_REISSUE_MAX_GENERATIONS)
            .expect("valid"),
        "chatbotgo:abc123:r2"
    );
    assert_eq!(
        reissued_client_request_id(&"a".repeat(157), 1)
            .expect("limit")
            .len(),
        160
    );
}

#[test]
fn reissued_ids_reject_out_of_range_generations() {
    for generation in [0, REPLY_REISSUE_MAX_GENERATIONS + 1] {
        assert!(matches!(
            reissued_client_request_id("chatbotgo:abc123", generation),
            Err(ReissueError::GenerationOutOfRange { .. })
        ));
    }
}

#[test]
fn reissued_ids_reject_invalid_bases() {
    assert!(matches!(
        reissued_client_request_id(" ", 1),
        Err(ReissueError::EmptyBase)
    ));
    assert!(matches!(
        reissued_client_request_id("chatbotgo:abc123:r1", 2),
        Err(ReissueError::BaseAlreadyReissued { .. })
    ));
    for base in [
        "a".repeat(158),
        "a".repeat(159),
        "chatbotgo:abc 123".to_owned(),
    ] {
        assert!(matches!(
            reissued_client_request_id(&base, 1),
            Err(ReissueError::InvalidCandidate(_))
        ));
    }
}

#[test]
fn reply_status_classification_is_exact() {
    for state in ["queued", "preparing", "prepared", "sending"] {
        assert_eq!(
            classify_reply_status(state),
            ReplyStatusClass::Pending,
            "{state}"
        );
    }
    assert_eq!(
        classify_reply_status("handoff_completed"),
        ReplyStatusClass::HandoffCompleted
    );
    assert_eq!(classify_reply_status("failed"), ReplyStatusClass::Failed);
    for state in [
        "outcome_unknown",
        "",
        "future_state",
        "HANDOFF_COMPLETED",
        " handoff_completed",
        "handoff_completed\n",
        "FAILED",
        "failed ",
        "sent",
        "pending",
        "canceled",
    ] {
        assert_eq!(
            classify_reply_status(state),
            ReplyStatusClass::Unknown,
            "{state:?}"
        );
    }
    assert_eq!(ReplyStatusClass::Unknown.as_str(), "outcome_unknown");
}

#[test]
fn room_not_joined_requires_failed_state_and_exact_reason() {
    let snapshot = |state: &str, reason: Option<&str>| ReplyStatusSnapshot {
        state: state.to_owned(),
        reason: reason.map(str::to_owned),
        ..ReplyStatusSnapshot::default()
    };
    assert!(!reply_status_room_not_joined(&snapshot("failed", None)));
    assert!(reply_status_room_not_joined(&snapshot(
        "failed",
        Some("room_not_joined")
    )));
    assert!(!reply_status_room_not_joined(&snapshot(
        "failed",
        Some("future_reason")
    )));
    assert!(!reply_status_room_not_joined(&snapshot(
        "outcome_unknown",
        Some("room_not_joined")
    )));
    assert!(!reply_status_room_not_joined(&snapshot(
        "failed",
        Some("ROOM_NOT_JOINED")
    )));
}

const BASE: &str = "chatbotgo:abc123";
const CONFLICT: &str = "conflict";

type Outcome = Result<u32, &'static str>;
type Sent = (String, u32);

struct Sends {
    outcomes: Mutex<Vec<Outcome>>,
    seen: Mutex<Vec<Sent>>,
}

impl Sends {
    fn new(mut outcomes: Vec<Outcome>) -> Self {
        outcomes.reverse();
        Self {
            outcomes: Mutex::new(outcomes),
            seen: Mutex::new(Vec::new()),
        }
    }

    fn send(&self, client_request_id: String, generation: u32) -> Ready<Outcome> {
        self.seen
            .lock()
            .expect("seen")
            .push((client_request_id, generation));
        ready(
            self.outcomes
                .lock()
                .expect("outcomes")
                .pop()
                .expect("scripted outcome"),
        )
    }

    fn seen(&self) -> Vec<Sent> {
        std::mem::take(&mut *self.seen.lock().expect("seen"))
    }
}

fn is_conflict(error: &&'static str) -> bool {
    *error == CONFLICT
}

async fn run(sends: &Sends) -> Result<u32, String> {
    send_with_reissue(
        BASE,
        reissued_client_request_id,
        is_conflict,
        |id, generation| sends.send(id, generation),
    )
    .await
    .map_err(|failure| failure.to_string())
}

fn ladder(generations: u32) -> Vec<Sent> {
    (0..generations)
        .map(|generation| match generation {
            0 => (BASE.to_owned(), 0),
            _ => (format!("{BASE}:r{generation}"), generation),
        })
        .collect()
}

#[tokio::test]
async fn conflicts_reissue_until_accepted() {
    let first = Sends::new(vec![Ok(7)]);
    let third = Sends::new(vec![Err(CONFLICT), Err(CONFLICT), Ok(9)]);
    let outcomes = (run(&first).await, run(&third).await);
    assert_eq!(
        (outcomes, first.seen(), third.seen()),
        ((Ok(7), Ok(9)), ladder(1), ladder(3))
    );
}

#[tokio::test]
async fn the_last_conflict_exhausts_the_ladder() {
    let sends = Sends::new(vec![Err(CONFLICT); 3]);
    let outcome = run(&sends).await;
    assert_eq!(
        (outcome, sends.seen().len()),
        (
            Err("iris: reply reissue generations exhausted: conflict".to_owned()),
            usize::try_from(REPLY_REISSUE_MAX_GENERATIONS + 1).expect("small")
        )
    );
}

#[tokio::test]
async fn other_errors_stop_at_their_generation() {
    let sends = Sends::new(vec![Err(CONFLICT), Err("down")]);
    let outcome = run(&sends).await;
    assert_eq!(
        (outcome, sends.seen()),
        (
            Err("iris: reply send failed at reissue generation 1: down".to_owned()),
            ladder(2)
        )
    );
}

#[tokio::test]
async fn a_base_that_cannot_be_reissued_keeps_the_conflict() {
    let sends = Sends::new(vec![Err(CONFLICT)]);
    let outcome = send_with_reissue(
        "chatbotgo:abc123:r1",
        reissued_client_request_id,
        is_conflict,
        |id, generation| sends.send(id, generation),
    )
    .await;
    let failure = outcome.expect_err("underivable");
    assert_eq!(
        failure.to_string(),
        "iris: derive reissued clientRequestId generation=1: iris: reply reissue base already carries a reissue suffix: base=\"chatbotgo:abc123:r1\""
    );
    assert!(matches!(
        failure,
        ReissueFailure::Underivable {
            generation: 1,
            conflict: CONFLICT,
            error: ReissueError::BaseAlreadyReissued { .. }
        }
    ));
}
