use crate::{
    CodexSession, Event, SteerOutcome, ThreadId, ThreadInfo, TurnId, TurnMode, approval, input,
    report,
};
use metldr_session_rpc::{Protocol, Rpc, clean_eof};
use serde_json::json;
use std::time::Duration;
use tokio::{
    process::Command,
    time::{advance, pause, resume, timeout},
};

fn peer(script: &str) -> Rpc {
    Rpc::spawn(Protocol::Codex, Command::new("sh").args(["-c", script])).unwrap()
}

fn session(script: &str) -> CodexSession {
    CodexSession {
        rpc: peer(script),
        info: ThreadInfo {
            id: ThreadId("thread-1".into()),
            session_id: "session-1".into(),
            model: "model".into(),
            provider: "provider".into(),
        },
        turn: Some(TurnId("turn-1".into())),
        connection: 1,
        pending_tools: Vec::new(),
        reports: report::Reports::default(),
        approvals: approval::Approvals::default(),
        inputs: input::Inputs::default(),
        steering: None,
        failed: false,
    }
}

async fn assert_killed(rpc: Rpc) {
    let exit = timeout(Duration::from_secs(1), rpc.close())
        .await
        .unwrap()
        .unwrap();
    assert!(!exit.forced && exit.code.is_none());
}

async fn leave_steer_time(ms: u64) {
    pause();
    advance(Duration::from_millis(15_000 - ms)).await;
    resume();
}

#[tokio::test(flavor = "current_thread")]
async fn steer_reply_is_delivered_after_interrupt_in_either_reply_order() {
    for steer_first in [true, false] {
        let script = if steer_first {
            "read -r steer; read -r interrupt; case \"$interrupt\" in *turn/interrupt*) ;; *) exit 9;; esac; printf '{\"id\":1,\"result\":{\"turnId\":\"turn-1\"}}\\n'; printf '{\"id\":2,\"result\":{}}\\n'"
        } else {
            "read -r steer; read -r interrupt; case \"$interrupt\" in *turn/interrupt*) ;; *) exit 9;; esac; printf '{\"id\":2,\"result\":{}}\\n'; printf '{\"id\":1,\"result\":{\"turnId\":\"turn-1\"}}\\n'"
        };
        let mut session = session(script);
        let turn = TurnId("turn-1".into());
        let request = session.steer(&turn, "correction").await.unwrap();
        assert!(
            session
                .prompt("new prompt", TurnMode::Configured)
                .await
                .is_err()
        );
        assert_eq!(
            session.interrupt().await.unwrap(),
            crate::Interrupt::Acknowledged
        );
        match session.next_event().await.unwrap() {
            Event::SteerResult {
                request: received,
                outcome,
            } => {
                assert_eq!(received, request);
                assert_eq!(outcome, SteerOutcome::Accepted { turn });
            }
            _ => panic!("expected steering receipt"),
        }
    }
    let mut session = session(
        "read -r steer; read -r interrupt; printf '%s\\n' '{\"id\":1,\"result\":{\"turnId\":\"turn-1\"}}'; sleep 0.4; printf '%s\\n' '{\"id\":2,\"result\":{}}'",
    );
    let turn = TurnId("turn-1".into());
    let request = session.steer(&turn, "correction").await.unwrap();
    leave_steer_time(200).await;
    assert_eq!(
        session.interrupt().await.unwrap(),
        crate::Interrupt::Acknowledged
    );
    assert!(
        matches!(session.next_event().await.unwrap(), Event::SteerResult { request:received, .. } if received == request)
    );
}

#[tokio::test(flavor = "current_thread")]
async fn steer_receipt_keeps_old_turn_after_terminal_event() {
    for rejected in [false, true] {
        let reply = if rejected {
            "{\"id\":1,\"error\":{\"code\":-1,\"message\":\"rejected\"}}"
        } else {
            "{\"id\":1,\"result\":{\"turnId\":\"turn-1\"}}"
        };
        let script = format!(
            "read -r steer; read -r interrupt; case \"$interrupt\" in *turn/interrupt*) ;; *) exit 9;; esac; printf '%s\\n' '{{\"method\":\"turn/completed\",\"params\":{{\"threadId\":\"thread-1\",\"turn\":{{\"id\":\"turn-1\",\"status\":\"interrupted\"}}}}}}'; printf '%s\\n' '{reply}'; printf '{{\"id\":2,\"result\":{{}}}}\\n'"
        );
        let mut session = session(&script);
        let turn = TurnId("turn-1".into());
        let request = session.steer(&turn, "correction").await.unwrap();
        assert!(
            session
                .prompt("new prompt", TurnMode::Configured)
                .await
                .is_err()
        );
        assert_eq!(
            session.interrupt().await.unwrap(),
            crate::Interrupt::Acknowledged
        );
        assert!(
            matches!(session.next_event().await.unwrap(), Event::Finished { turn: ended, .. } if ended == turn)
        );
        match session.next_event().await.unwrap() {
            Event::SteerResult {
                request: received,
                outcome,
            } => {
                assert_eq!(received, request);
                assert_eq!(
                    outcome,
                    if rejected {
                        SteerOutcome::Rejected { code: -1 }
                    } else {
                        SteerOutcome::Accepted { turn }
                    }
                );
            }
            _ => panic!("expected steering receipt"),
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn invalid_steer_replies_and_expired_or_blocked_io_poison_the_peer() {
    for reply in [
        "{\"id\":99,\"result\":{\"turnId\":\"turn-1\"}}",
        "{\"id\":1,\"error\":{\"code\":-1}}",
        "{\"id\":1,\"result\":{\"turnId\":\"other-turn\"}}",
        "{\"id\":1,\"result\":{},\"error\":{\"code\":-1,\"message\":\"rejected\"}}",
        "{\"id\":1,\"result\":{\"turnId\":\"turn-1\"}}\\n{\"id\":1,\"result\":{\"turnId\":\"turn-1\"}}",
    ] {
        let script = format!("read -r steer; printf '%b\\n' '{reply}'; exec sleep 60");
        let mut session = session(&script);
        session
            .steer(&TurnId("turn-1".into()), "correction")
            .await
            .unwrap();
        if reply.contains("\\n{") {
            assert!(matches!(
                session.next_event().await.unwrap(),
                Event::SteerResult { .. }
            ));
        }
        assert!(session.next_event().await.is_err());
        assert!(session.failed);
        assert_killed(session.rpc).await;
    }

    let mut session = session("read -r steer; exec sleep 60");
    session
        .steer(&TurnId("turn-1".into()), "correction")
        .await
        .unwrap();
    leave_steer_time(20).await;
    assert!(session.next_event().await.is_err());
    assert!(session.failed);
    assert_killed(session.rpc).await;

    let mut rpc = peer("exec sleep 60");
    assert!(
        rpc.begin_steer(json!({"held":"x".repeat(900_000)}))
            .await
            .is_err()
    );
    assert_eq!(
        rpc.begin_steer(json!({})).await.unwrap_err().to_string(),
        "Codex connection cannot be reused"
    );
    assert_killed(rpc).await;
}

#[tokio::test(flavor = "current_thread")]
async fn clean_stdout_eof_allows_normal_process_close() {
    let mut rpc = peer("exec 1>&-; read -r ignored || :");
    let error = rpc.next().await.unwrap_err();
    assert!(clean_eof(error.as_ref()));
    let exit = rpc.close().await.unwrap();
    assert_eq!(exit.code, Some(0));
    assert!(!exit.forced && exit.drained);
}
