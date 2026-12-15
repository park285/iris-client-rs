use std::future::{Ready, ready};
use std::sync::Mutex;
use std::time::Duration;

use super::{
    REPLY_ADMISSION_RETENTION, REPLY_AUTOMATIC_REPLAY_HORIZON, REPLY_REISSUE_MAX_GENERATIONS,
    REPLY_REPLAY_HORIZON_MARGIN, ReissueError, ReissueFailure, ReplyStatusClass,
    classify_reply_status, reissued_client_request_id, reply_status_room_not_joined,
    send_with_reissue,
};
use crate::error::{Error, HttpError, chain_text};
use crate::types::{ReplyState, ReplyStatusSnapshot};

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
        reissued_client_request_id("chatbotrs:abc123", 1).expect("valid"),
        "chatbotrs:abc123:r1"
    );
    assert_eq!(
        reissued_client_request_id("chatbotrs:abc123", REPLY_REISSUE_MAX_GENERATIONS)
            .expect("valid"),
        "chatbotrs:abc123:r2"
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
            reissued_client_request_id("chatbotrs:abc123", generation),
            Err(ReissueError::GenerationOutOfRange { .. })
        ));
    }
}

#[test]
fn client_request_id_alphabet_matches_the_reissue_contract() {
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789._:-";
    for byte in 0_u8..=127 {
        let candidate = format!("test-{}-id", char::from(byte));
        let allowed = alphabet.contains(&byte);
        assert_eq!(
            crate::validate_client_request_id(&candidate).is_ok(),
            allowed,
            "{byte}"
        );
        assert_eq!(
            reissued_client_request_id(&candidate, 1).is_ok(),
            allowed,
            "{byte}"
        );
    }
    for (length, accepted) in [(7, false), (8, true), (160, true), (161, false)] {
        let id = format!("　{}　", "a".repeat(length));
        assert_eq!(crate::validate_client_request_id(&id).is_ok(), accepted);
    }
    assert!(crate::validate_client_request_id("example-한").is_err());
}

#[test]
fn reissued_ids_reject_invalid_bases() {
    assert!(matches!(
        reissued_client_request_id(" ", 1),
        Err(ReissueError::EmptyBase)
    ));
    assert!(matches!(
        reissued_client_request_id("chatbotrs:abc123:r1", 2),
        Err(ReissueError::BaseAlreadyReissued { .. })
    ));
    for base in [
        "a".repeat(158),
        "a".repeat(159),
        "chatbotrs:abc 123".to_owned(),
    ] {
        assert!(matches!(
            reissued_client_request_id(&base, 1),
            Err(ReissueError::InvalidCandidate(_))
        ));
    }
}

#[test]
fn reply_status_classification_is_exact() {
    assert_eq!(
        classify_reply_status(&ReplyState::Queued),
        ReplyStatusClass::Pending
    );
    assert_eq!(
        classify_reply_status(&ReplyState::InFlight),
        ReplyStatusClass::Pending
    );
    for state in ["queued", "preparing", "prepared", "sending"] {
        assert_eq!(
            classify_reply_status(&ReplyState::from(state)),
            ReplyStatusClass::Pending,
            "{state}"
        );
    }
    assert_eq!(
        classify_reply_status(&ReplyState::from("handoff_completed")),
        ReplyStatusClass::HandoffCompleted
    );
    assert_eq!(
        classify_reply_status(&ReplyState::from("failed")),
        ReplyStatusClass::Failed
    );
    assert_unknown_reply_states();
    assert_eq!(ReplyStatusClass::Unknown.as_str(), "outcome_unknown");
}

fn assert_unknown_reply_states() {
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
            classify_reply_status(&ReplyState::from(state)),
            ReplyStatusClass::Unknown,
            "{state:?}"
        );
    }
}

#[test]
fn room_not_joined_requires_failed_state_and_exact_reason() {
    let snapshot = |state: &str, reason: Option<&str>| ReplyStatusSnapshot {
        state: ReplyState::from(state),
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

const BASE: &str = "chatbotrs:abc123";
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
async fn generation_zero_trims_base_like_reissued_generations() {
    let sends = Sends::new(vec![Err(CONFLICT), Ok(1)]);
    let outcome = send_with_reissue(
        "  chatbotrs:abc123\t",
        reissued_client_request_id,
        is_conflict,
        |id, generation| sends.send(id, generation),
    )
    .await;
    assert!(matches!(outcome, Ok(1)));
    assert_eq!(sends.seen(), ladder(2));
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
        "chatbotrs:abc123:r1",
        reissued_client_request_id,
        is_conflict,
        |id, generation| sends.send(id, generation),
    )
    .await;
    let failure = outcome.expect_err("underivable");
    assert_eq!(
        failure.to_string(),
        "iris: derive reissued clientRequestId generation=1: iris: reply reissue base already carries a reissue suffix: base=\"chatbotrs:abc123:r1\""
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

#[test]
fn reissue_errors_do_not_duplicate_display_and_source() {
    let candidate = ReissueError::InvalidCandidate(Error::message("bad id"));
    assert_eq!(chain_text(&candidate), candidate.to_string());
    assert!(std::error::Error::source(&candidate).is_none());

    let failure: ReissueFailure<Error, ReissueError> = ReissueFailure::Rejected {
        generation: 1,
        error: Error::message("boom"),
    };
    assert_eq!(chain_text(&failure), failure.to_string());
    assert!(std::error::Error::source(&failure).is_none());
}

#[test]
fn derived_id_lengths_match_wire_limits() {
    for length in 0..=161 {
        for generation in 1..=2 {
            let base = "a".repeat(length);
            let result = reissued_client_request_id(&format!(" {base}\t"), generation);
            assert_eq!(result.is_ok(), (5..=157).contains(&length));
            if let Ok(id) = result {
                assert_eq!(id, format!("{base}:r{generation}"));
                std::assert_matches!(
                    reissued_client_request_id(&id, 1),
                    Err(ReissueError::BaseAlreadyReissued { .. })
                );
            }
        }
    }
}

#[test]
fn derived_id_suffix_requires_ascii_digits() {
    for suffix in [":r0", ":r003", ":r9999"] {
        std::assert_matches!(
            reissued_client_request_id(&format!("{BASE}{suffix}"), 1),
            Err(ReissueError::BaseAlreadyReissued { .. })
        );
    }
    for suffix in [":r", ":r1x", ":r2:other"] {
        assert!(reissued_client_request_id(&format!("{BASE}{suffix}"), 1).is_ok());
    }
}

const FAILED: (u16, &str) = (409, "CLIENT_REQUEST_ID_FAILED");

fn scripted_reply(status: u16, code: &str, generation: u32) -> Result<u32, Error> {
    if status == 202 {
        return Ok(generation);
    }
    Err(Error::http(
        HttpError::new(status, "/reply", "").with_code(Some(code.to_owned())),
    ))
}

async fn check_reply_trace(trace: [(u16, &str); 3]) {
    let mut seen = Vec::new();
    let result = send_with_reissue(
        BASE,
        reissued_client_request_id,
        Error::is_pre_handoff_client_request_id_conflict,
        |id, generation| {
            let (status, code) = trace[seen.len()];
            seen.push((id, generation));
            ready(scripted_reply(status, code, generation))
        },
    )
    .await;
    let first_terminal = trace.iter().position(|&answer| answer != FAILED);
    let last = u32::try_from(first_terminal.unwrap_or(2)).expect("three generations");
    assert_eq!(seen, ladder(last + 1), "{trace:?}");
    assert_terminal(first_terminal.map(|i| trace[i]), last, result);
}

fn assert_terminal(
    terminal: Option<(u16, &str)>,
    last: u32,
    result: Result<u32, ReissueFailure<Error, ReissueError>>,
) {
    match (terminal, result) {
        (Some((202, _)), Ok(generation)) => assert_eq!(generation, last),
        (Some((status, code)), Err(ReissueFailure::Rejected { generation, error })) => {
            assert_eq!(generation, last);
            assert_eq!(error.http_error().expect("HTTP failure").status(), status);
            assert_eq!(error.http_error_code(), Some(code));
        }
        (None, Err(ReissueFailure::Exhausted { error })) => {
            assert_eq!(error.http_error_code(), Some(FAILED.1));
        }
        (_, other) => panic!("unexpected outcome {other:?} for {terminal:?} at {last}"),
    }
}

#[tokio::test]
async fn every_reissue_trace_stops_at_the_first_terminal_result() {
    let replies = [
        FAILED,
        (202, "accepted"),
        (409, "CLIENT_REQUEST_ID_OUTCOME_UNKNOWN"),
        (409, "CLIENT_REQUEST_ID_PAYLOAD_MISMATCH"),
        (409, "CLIENT_REQUEST_ID_ALREADY_EXISTS"),
        (429, "limited"),
        (503, FAILED.1),
    ];
    let count = replies.len();
    for n in 0..count.pow(3) {
        let trace = [
            replies[n / count / count],
            replies[n / count % count],
            replies[n % count],
        ];
        check_reply_trace(trace).await;
    }
}

#[tokio::test]
async fn failed_second_derivation_retains_both_errors_and_stops() {
    let sends = Sends::new(vec![Err(CONFLICT), Err(CONFLICT)]);
    let result = send_with_reissue(
        BASE,
        |base, generation| match generation {
            1 => Ok(format!("{base}:r1")),
            _ => Err("cannot derive"),
        },
        is_conflict,
        |id, generation| sends.send(id, generation),
    )
    .await;
    assert_eq!(sends.seen(), ladder(2));
    std::assert_matches!(
        result,
        Err(ReissueFailure::Underivable {
            generation: 2,
            conflict: CONFLICT,
            error: "cannot derive"
        })
    );
}
