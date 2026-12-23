//! The submit receipt for a voice take (#3547): the sent log line carries the
//! attachment and marker counts, so one repro names the door that spent (or
//! kept) the chips. Pure source pins: the GUI test binary has no gpui
//! test-support, so the log call is pinned where it lives.

const EDITOR: &str = include_str!("../editor.rs");

#[test]
fn sent_log_carries_attachment_and_marker_counts() {
    let at = EDITOR.find("voice capture: sent").expect("sent log line");
    let line = &EDITOR[at..at + 260];
    assert!(
        line.contains("attachments={}"),
        "receipt names the chips spent: {line}"
    );
    assert!(
        line.contains("markers={}"),
        "receipt names the markers on the wire: {line}"
    );
}

#[test]
fn receipt_counts_the_taken_attachments_after_the_spend() {
    let submit = EDITOR.find("fn submit(&mut self").expect("submit door");
    let body = &EDITOR[submit..submit + 2600];
    let take = body.find("take_attachments").expect("submit spends chips");
    let log = body.find("voice capture: sent").expect("sent log");
    assert!(
        take < log,
        "the spend happens before the receipt is written"
    );
    let call = &body[log..log + 260];
    assert!(
        call.contains("attachments.len()"),
        "count reads the taken vec, not the live chips: {call}"
    );
    assert!(
        call.contains("payload.matches"),
        "marker count reads the payload actually emitted: {call}"
    );
}
