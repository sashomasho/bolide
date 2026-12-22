use super::*;

#[::core::prelude::v1::test]
fn clusters_grouped_entries_at_first_member_position() {
    let mk = |name: &str, group: Option<&str>| SavedSearch {
        name: name.to_string(),
        query: format!("tag:{name}"),
        icon: None,
        group: group.map(str::to_string),
        key: None,
    };
    let ordered = order_entries_by_group(vec![
        mk("Inbox", None),
        mk("Alerts", Some("Work")),
        mk("Personal", None),
        mk("GitLab", Some("Work")),
        mk("Receipts", Some("Finance")),
    ]);
    let names: Vec<&str> = ordered.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["Inbox", "Alerts", "GitLab", "Personal", "Receipts"]
    );

    // Move inside a group: GitLab up swaps with Alerts.
    let moved_in_group =
        compute_reordered_names(&ordered, MoveTarget::Entry("GitLab"), -1).unwrap();
    assert_eq!(
        moved_in_group,
        vec!["Inbox", "GitLab", "Alerts", "Personal", "Receipts"]
    );
    // Moving Alerts up hits the top of its group.
    assert!(compute_reordered_names(&ordered, MoveTarget::Entry("Alerts"), -1).is_none());

    // Moving an ungrouped entry (Inbox) down moves it past the whole Work group.
    let moved_ungrouped = compute_reordered_names(&ordered, MoveTarget::Entry("Inbox"), 1).unwrap();
    assert_eq!(
        moved_ungrouped,
        vec!["Alerts", "GitLab", "Inbox", "Personal", "Receipts"]
    );

    // Moving a whole group (Work) down swaps it past Personal.
    let moved_group = compute_reordered_names(&ordered, MoveTarget::Group("Work"), 1).unwrap();
    assert_eq!(
        moved_group,
        vec!["Inbox", "Personal", "Alerts", "GitLab", "Receipts"]
    );
}
