use serde_json::Value;
use std::{ffi::OsStr, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
};

fn join(binary: &OsStr, connection: &str) -> Child {
    Command::new(binary)
        .args(["join", "--connection-string-env", "CALL_TEST_CONNECTION"])
        .env("CALL_TEST_CONNECTION", connection)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("start the Explorer room client")
}

async fn observe(child: &mut Child, room: &str, me: &str, other: &str) -> String {
    let mut lines = BufReader::new(child.stdout.as_mut().unwrap()).lines();
    let mut room_sid = None;
    let mut saw_other = false;
    while let Some(line) = lines.next_line().await.expect("read room client output") {
        let event: Value = serde_json::from_str(&line).expect("room client JSON event");
        match event["event"].as_str() {
            Some("connected") => {
                assert_eq!(event["room"], room);
                assert_eq!(event["identity"], me);
                let sid = event["room_sid"].as_str().expect("LiveKit room SID");
                assert!(!sid.is_empty());
                room_sid = Some(sid.to_owned());
            }
            Some("participant_connected") if event["identity"] == other => saw_other = true,
            Some("error" | "disconnected") => panic!("room client lost its connection"),
            _ => {}
        }
        if saw_other && let Some(sid) = room_sid.take() {
            return sid;
        }
    }
    panic!("room client exited before observing the other participant");
}

/// Use the actual URLs received by each participant through Social. Each client
/// must see the other wallet in the same incarnation of the original call room.
pub(super) async fn verify(
    binary: std::ffi::OsString,
    call_id: &str,
    caller: (&str, &str),
    callee: (&str, &str),
) {
    let room = crate::comms::rooms::private_voice_chat_room_name(&call_id.parse().unwrap());
    assert_ne!(caller.0, callee.0);
    let mut caller_client = join(&binary, caller.1);
    let mut callee_client = join(&binary, callee.1);
    let (caller_sid, callee_sid) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(
            observe(&mut caller_client, &room, caller.0, callee.0),
            observe(&mut callee_client, &room, callee.0, caller.0)
        )
    })
    .await
    .expect("both room clients see the other participant before the deadline");
    assert_eq!(caller_sid, callee_sid);
    drop(caller_client.stdin.take());
    drop(callee_client.stdin.take());
    let (caller_exit, callee_exit) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(caller_client.wait(), callee_client.wait())
    })
    .await
    .expect("room clients exit after leaving");
    assert!(caller_exit.unwrap().success() && callee_exit.unwrap().success());
}
