//! The chord chain, end to end (#3547): chord -> Send intent -> land -> the
//! one submit door, and the single spend of the chips. The #3449 pins hold
//! submit's payload order and main_test holds the keymap; nothing held the
//! links between them, so a door could bypass submit and leave the chips
//! parked without a single test going red. Source pins: the GUI test binary
//! has no gpui test-support.

const EDITOR: &str = include_str!("../editor.rs");

fn body<'a>(start: &str, len: usize) -> &'a str {
    let at = EDITOR.find(start).expect(start);
    EDITOR
        .get(at..at + len)
        .expect("window lands mid-character")
}

#[test]
fn chord_forwards_the_send_intent() {
    let toggle = body("fn toggle_voice(", 400);
    assert!(
        toggle.contains("self.toggle_dictation(TakeEnd::Send, cx)"),
        "the chord is the one caller that says Send: {toggle}"
    );
}

#[test]
fn land_receives_the_spent_intent_and_hands_it_to_submit() {
    let pump = body("let answer = match self.voice_transcription", 1600);
    assert!(
        pump.contains("let send = std::mem::take(&mut self.voice_send_on_land);"),
        "the intent is taken once, at the land: {pump}"
    );
    assert!(
        pump.contains("self.land_voice(spoken, send, cx)"),
        "the land gets the intent, not a fresh guess: {pump}"
    );
    let land = body("fn land_voice(", 2200);
    assert!(
        land.contains("if send {\n            self.submit(cx);\n        }"),
        "a Send take goes out through the one submit door: {land}"
    );
    assert!(
        !land.contains("EditorEvent::Sent"),
        "land must not grow a second send door: {land}"
    );
}

#[test]
fn submit_spends_the_chips_exactly_once() {
    let submit = body("fn submit(&mut self", 2600);
    assert_eq!(
        submit.matches("take_attachments").count(),
        1,
        "one spend per send: {submit}"
    );
    let clear = body("fn clear_after_send(", 1200);
    assert!(
        !clear.contains("self.attachments"),
        "the clear must not put spent chips back: {clear}"
    );
}

#[test]
fn the_send_intent_is_taken_once_per_take() {
    assert_eq!(
        EDITOR
            .matches("std::mem::take(&mut self.voice_send_on_land)")
            .count(),
        1,
        "a second take of the intent would arm the next take with this press"
    );
}
