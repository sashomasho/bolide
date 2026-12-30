use super::{ThreadViewEvent, same_maildir_file};
use crate::mail::compose::ComposeStart;
use std::path::Path;

#[::core::prelude::v1::test]
fn an_attached_email_cannot_act_on_the_mailbox() {
    let id = || "real@x.bg".to_string();
    let refused = [
        ThreadViewEvent::StepThread(1),
        ThreadViewEvent::MutateThreadTags {
            thread_id: id(),
            add: vec!["deleted".into()],
            remove: Vec::new(),
            label: String::new(),
        },
        ThreadViewEvent::MutateMessagesTags {
            thread_id: id(),
            message_ids: vec![id()],
            add: vec!["deleted".into()],
            remove: Vec::new(),
            label: String::new(),
        },
        ThreadViewEvent::PromptMessagesTags {
            thread_id: id(),
            message_ids: vec![id()],
            title: String::new(),
            subtitle: String::new(),
            current_tags: Vec::new(),
        },
        ThreadViewEvent::OpenCompose(ComposeStart::Reply {
            message_id: id(),
            thread_id: id(),
            all: false,
        }),
    ];
    assert!(refused.iter().all(ThreadViewEvent::needs_mailbox));
    let allowed = [
        ThreadViewEvent::Close,
        ThreadViewEvent::Toast(String::new(), false),
        ThreadViewEvent::OpenSearchNewTab(String::new()),
    ];
    assert!(!allowed.iter().any(ThreadViewEvent::needs_mailbox));
}

#[::core::prelude::v1::test]
fn a_flag_rename_is_the_same_file() {
    let p = |s: &str| Path::new(s).to_path_buf();
    // Reading it: new/ -> cur/, Seen flag added.
    assert!(same_maildir_file(
        &p("/m/INBOX/new/1734.M1P2.host"),
        &p("/m/INBOX/cur/1734.M1P2.host:2,S")
    ));
    // Flagging it.
    assert!(same_maildir_file(
        &p("/m/INBOX/cur/1734.M1P2.host:2,S"),
        &p("/m/INBOX/cur/1734.M1P2.host:2,FS")
    ));
    // Another folder or another file is not.
    assert!(!same_maildir_file(
        &p("/m/INBOX/cur/1734.M1P2.host:2,S"),
        &p("/m/Archive/cur/1734.M1P2.host:2,S")
    ));
    assert!(!same_maildir_file(
        &p("/m/INBOX/cur/1734.M1P2.host:2,S"),
        &p("/m/INBOX/cur/1999.M5P6.host:2,S")
    ));
    // Outside a maildir only the same path is.
    assert!(!same_maildir_file(&p("/tmp/a.eml"), &p("/tmp/a.eml:2,S")));
}
