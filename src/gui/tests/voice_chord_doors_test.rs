//! The two doors that kept chips behind a chord take (#3547): a text-only
//! Send beside waiting chips still submits, and the seeker card hands the
//! chord to the focused composer when that composer holds chips. Source pins
//! only: the GUI test binary has no gpui test-support.

const EDITOR: &str = include_str!("../editor.rs");
const FINDER: &str = include_str!("../dashboard_finder.rs");

#[test]
fn text_only_send_beside_chips_submits() {
    let at = EDITOR
        .find("let Some(clip) = spoken.audio else {")
        .expect("text-only door");
    let block = EDITOR
        .get(at..at + 700)
        .expect("window lands mid-character");
    assert!(
        block.contains("if send && !self.attachments.is_empty()"),
        "send intent plus chips must submit: {block}"
    );
    let guard = block.find("if send").expect("guard");
    let submit = block
        .find("self.submit(cx)")
        .expect("submit call in the door");
    assert!(submit > guard, "submit sits under the send-and-chips guard");
}

#[test]
fn park_text_only_take_stays_at_the_caret() {
    let at = EDITOR
        .find("let Some(clip) = spoken.audio else {")
        .expect("text-only door");
    let block = EDITOR
        .get(at..at + 700)
        .expect("window lands mid-character");
    assert!(
        block.contains("self.insert_dictation(&spoken.text, cx)"),
        "words still land at the caret"
    );
}

#[test]
fn card_chord_hands_over_when_the_composer_holds_chips() {
    let at = FINDER.find("ks.key == \"r\"").expect("card chord");
    let block = FINDER
        .get(at..at + 900)
        .expect("window lands mid-character");
    assert!(
        block.contains("has_attachments()"),
        "card reads the focused composer chips: {block}"
    );
    assert!(
        block.contains("toggle_dictation("),
        "chord records into the composer"
    );
    assert!(block.contains("TakeEnd::Send"), "and sends, not parks");
    assert!(
        block.contains("self.seeker_dictate(cx)"),
        "empty composer keeps the card chord (#3044)"
    );
}

#[test]
fn composer_exposes_its_chip_count() {
    assert!(
        EDITOR.contains("fn has_attachments(&self) -> bool"),
        "accessor for the card door"
    );
}
