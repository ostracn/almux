use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use tempfile::tempdir;
use zmux_mux::ipc::{IpcClient, IpcCommand, IpcResponse, IpcServer};
use zmux_mux::mailbox::MailRecipient;
use zmux_mux::workspace::{SplitAxis, WorkspaceManager};

fn setup() -> (WorkspaceManager, u64, u64, u64) {
    let mut mgr = WorkspaceManager::new();
    let (ws, p1) = mgr.create_workspace("ws", PathBuf::from("."));
    let p2 = mgr.split_pane(ws, p1, SplitAxis::Horizontal).unwrap();
    (mgr, ws, p1, p2)
}

#[test]
fn take_unread_returns_in_order_then_empty() {
    let (mut mgr, ws, p1, p2) = setup();
    mgr.send_mail(ws, p1, MailRecipient::Pane(p2), None, "one".into())
        .unwrap();
    mgr.send_mail(
        ws,
        p1,
        MailRecipient::Pane(p2),
        Some("s".into()),
        "two".into(),
    )
    .unwrap();
    let got = mgr.take_unread(ws, p2).unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].body, "one");
    assert_eq!(got[1].body, "two");
    assert!(mgr.take_unread(ws, p2).unwrap().is_empty());
    assert_eq!(mgr.unread_mail_count(ws, p2), 0);
}

#[test]
fn take_unread_leaves_other_panes_mail_untouched() {
    let (mut mgr, ws, p1, p2) = setup();
    mgr.send_mail(ws, p2, MailRecipient::Pane(p1), None, "for p1".into())
        .unwrap();
    assert!(mgr.take_unread(ws, p2).unwrap().is_empty());
    assert_eq!(mgr.unread_mail_count(ws, p1), 1);
}

#[test]
fn take_unread_all_is_taken_once_per_pane_and_not_by_sender() {
    let mut mgr = WorkspaceManager::new();
    let (ws, p1) = mgr.create_workspace("ws", PathBuf::from("."));
    let p2 = mgr.split_pane(ws, p1, SplitAxis::Horizontal).unwrap();
    let p3 = mgr.split_pane(ws, p2, SplitAxis::Vertical).unwrap();
    mgr.send_mail(ws, p1, MailRecipient::All, None, "hi all".into())
        .unwrap();
    assert!(mgr.take_unread(ws, p1).unwrap().is_empty());
    assert_eq!(mgr.take_unread(ws, p2).unwrap().len(), 1);
    assert!(mgr.take_unread(ws, p2).unwrap().is_empty());
    assert_eq!(mgr.take_unread(ws, p3).unwrap().len(), 1);
    assert!(mgr.take_unread(ws, p3).unwrap().is_empty());
}

#[test]
fn take_unread_skips_acked_mail() {
    let (mut mgr, ws, p1, p2) = setup();
    let m = mgr
        .send_mail(ws, p1, MailRecipient::Pane(p2), None, "a".into())
        .unwrap();
    mgr.send_mail(ws, p1, MailRecipient::Pane(p2), None, "b".into())
        .unwrap();
    mgr.ack_mail(ws, p2, m.id).unwrap();
    let got = mgr.take_unread(ws, p2).unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].body, "b");
}

#[test]
fn take_unread_bumps_revision_only_when_something_taken() {
    let (mut mgr, ws, p1, p2) = setup();
    let r0 = mgr.revision();
    assert!(mgr.take_unread(ws, p2).unwrap().is_empty());
    assert_eq!(mgr.revision(), r0);
    mgr.send_mail(ws, p1, MailRecipient::Pane(p2), None, "x".into())
        .unwrap();
    let r1 = mgr.revision();
    assert_eq!(mgr.take_unread(ws, p2).unwrap().len(), 1);
    assert!(mgr.revision() > r1);
    let r2 = mgr.revision();
    assert!(mgr.take_unread(ws, p2).unwrap().is_empty());
    assert_eq!(mgr.revision(), r2);
}

#[test]
fn take_unread_errors_for_unknown_workspace_and_pane() {
    let (mut mgr, ws, p1, _p2) = setup();
    assert!(mgr.take_unread(ws + 100, p1).is_err());
    assert!(mgr.take_unread(ws, p1 + 100).is_err());
}

#[tokio::test]
async fn ipc_take_mail_returns_message_once_and_errors_for_unknown_pane() {
    let home = tempdir().unwrap();
    let manager = Arc::new(Mutex::new(WorkspaceManager::new()));
    let (ws, p1, p2) = {
        let mut mgr = manager.lock().unwrap();
        let (ws, p1) = mgr.create_workspace("ws", PathBuf::from("."));
        let p2 = mgr.split_pane(ws, p1, SplitAxis::Horizontal).unwrap();
        (ws, p1, p2)
    };
    let server = IpcServer::start(home.path(), Arc::clone(&manager))
        .await
        .unwrap();
    let client = IpcClient::from_home(home.path()).unwrap();

    client
        .send(&IpcCommand::SendMail {
            workspace_id: ws,
            from_pane: p1,
            to: MailRecipient::Pane(p2),
            subject: None,
            body: "ping".into(),
        })
        .await
        .unwrap();

    let take = IpcCommand::TakeMail {
        workspace_id: ws,
        pane_id: p2,
    };
    match client.send(&take).await.unwrap() {
        IpcResponse::MailInbox { messages } => {
            assert_eq!(messages.len(), 1);
            assert_eq!(messages[0].body, "ping");
        }
        other => panic!("unexpected response: {other:?}"),
    }
    match client.send(&take).await.unwrap() {
        IpcResponse::MailInbox { messages } => assert!(messages.is_empty()),
        other => panic!("unexpected response: {other:?}"),
    }
    match client
        .send(&IpcCommand::TakeMail {
            workspace_id: ws,
            pane_id: p2 + 100,
        })
        .await
        .unwrap()
    {
        IpcResponse::Error { .. } => {}
        other => panic!("unexpected response: {other:?}"),
    }

    server.shutdown();
}

#[test]
fn take_mail_command_deserializes_from_json() {
    let cmd: IpcCommand =
        serde_json::from_str(r#"{"cmd":"take_mail","workspace_id":1,"pane_id":1}"#).unwrap();
    assert!(matches!(
        cmd,
        IpcCommand::TakeMail {
            workspace_id: 1,
            pane_id: 1
        }
    ));
}
