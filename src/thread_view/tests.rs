use super::same_maildir_file;
use std::path::Path;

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
