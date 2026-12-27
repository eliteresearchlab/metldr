use super::*;

#[tokio::test(flavor = "current_thread")]
async fn cancelled_rpc_and_blocked_write_kill_child_and_poison_connection() {
    for protocol in [Protocol::Codex, Protocol::OpenCode] {
        for blocked_write in [false, true] {
            let mut rpc = Rpc::spawn(protocol, Command::new("sleep").arg("60")).unwrap();
            let deadline = Duration::from_millis(30);
            if blocked_write {
                assert!(
                    timeout(deadline, rpc.send(json!({"held":"x".repeat(900_000)})))
                        .await
                        .is_err()
                );
            } else {
                assert!(
                    timeout(deadline, rpc.call("held", json!({})))
                        .await
                        .is_err()
                );
            }
            assert!(!rpc.healthy);
            assert!(rpc.call("later", json!({})).await.is_err());
            let status = timeout(Duration::from_secs(1), rpc.child.wait())
                .await
                .unwrap()
                .unwrap();
            assert!(!status.success());
        }
    }
}
