//! Seeker: one ranker for the terminal and the window.
//!
//! The owner asked for Spotlight scoped to the app: one chord, a card in the
//! middle, the caret in the field, and everything in this app findable by the
//! word the user already has in their head. That word is often not the name of
//! the thing: `voice` has to find `/whisper`, `upgrade` has to find `/evolve`,
//! `rsi` has to find `/mission-control`.
//!
//! None of that may live in a frontend. Two frontends ranking the same query
//! differently is the drift this module exists to prevent, so the scoring, the
//! keyword table, the ordering and the state all live here, with no terminal
//! and no UI toolkit in sight (#2458).

use super::query::{NormalizedQuery, field_tokens};
use super::text_field::TextField;
use std::time::{Duration, Instant};

// The word walks and the caret math moved to `text_field` when the name
// prompts needed the same engine (#2892). They stay re-exported here so the
// composers and the window keep importing them from the module they always
// did, and there is exactly one copy of the walk.
pub use super::text_field::{byte_to_char, next_word_end, previous_word_start};

/// How long the field's caret keeps blinking after the last keystroke. Past
/// this the field goes quiet and the caret hides, the way Spotlight's does
/// once typing stops; the next key brings it back (#2531).
pub const CARET_IDLE_AFTER: Duration = Duration::from_millis(1600);

/// Whether the caret is live at `now`, given the last key at `last`.
///
/// The rule lives here, shared, so the terminal and the window cannot pick
/// different idle windows and so the behaviour has a test that runs without
/// a UI (#2531).
pub fn caret_blinks(last: Instant, now: Instant, idle_after: Duration) -> bool {
    now.saturating_duration_since(last) < idle_after
}

/// What a row is, which decides how it is labelled and how ties break.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum PaletteKind {
    /// A slash command the frontend runs.
    Command,
    /// A screen or panel the frontend can show.
    Surface,
    /// A direct interface action, such as opening or closing the sidebar.
    Action,
    /// A client-specific chord from the shared help table.
    Help,
    /// A conversation from the rail.
    Session,
    /// A provider model from the catalogue.
    Model,
    /// A skill from `skills/`.
    Skill,
    /// A command from the user's own `commands.toml`.
    UserCommand,
    /// A messaging channel the agent can be reached on: the row starts its
    /// setup instead of describing it (#2462).
    Channel,
    /// A documentation page, opened in the default browser.
    Docs,
    /// The miss row: the query matched nothing, so the card offers to start
    /// a fresh session with the typed text as the request (#2482).
    Ask,
    /// The create-topic row: picking it re-arms the same card as a session
    /// picker, and the conversation picked there receives the topic (#2482).
    NewTopic,
    /// The favorite row: same picker, but the pick pins the conversation to
    /// the top of the rail instead of naming a topic (#2487).
    Favorite,
    /// The calculator answer: the query is arithmetic, so the card prints the
    /// result above every search row and picking the row (which yields
    /// `PaletteAction::Calc`) copies it. Not part of the catalogue, so it never
    /// pays for ranked search.
    Calc,
}

impl PaletteKind {
    /// The word printed down the right of the row.
    pub fn label(self) -> &'static str {
        match self {
            PaletteKind::Command => "command",
            PaletteKind::Surface => "surface",
            PaletteKind::Action => "action",
            PaletteKind::Help => "help",
            PaletteKind::Session => "session",
            PaletteKind::Model => "model",
            PaletteKind::Skill => "skill",
            PaletteKind::UserCommand => "yours",
            PaletteKind::Channel => "channel",
            PaletteKind::Docs => "docs",
            PaletteKind::Ask => "ask",
            PaletteKind::NewTopic => "new topic",
            PaletteKind::Favorite => "favorite",
            PaletteKind::Calc => "calc",
        }
    }

    /// Tie-break rank: an action beats a destination, a destination beats one
    /// more conversation. Lower wins, and it only decides equal scores.
    fn rank(self) -> u8 {
        match self {
            PaletteKind::Command => 0,
            PaletteKind::Surface => 1,
            PaletteKind::Help | PaletteKind::Skill => 2,
            // A setup row is an action, so it sits with the surfaces: for the
            // query `telegram` it is printed above the docs page that carries
            // the same name (#2462).
            PaletteKind::Channel => 1,
            PaletteKind::Docs => 3,
            PaletteKind::UserCommand => 4,
            PaletteKind::Model => 5,
            PaletteKind::Session => 6,
            // The miss row only ever prints alone, so its rank is a formality:
            // dead last keeps it out of the way should that ever change.
            PaletteKind::Ask => 7,
            // An action, so it sits with the destinations, above chats.
            PaletteKind::Action | PaletteKind::NewTopic | PaletteKind::Favorite => 1,
            // The answer is pinned above every row by the ranker, never sorted
            // into place, so this rank only has to exist. Best-first keeps it
            // right should that pin ever move.
            PaletteKind::Calc => 0,
        }
    }

    /// The rank the IDLE card orders by: with nothing typed every score is
    /// equal, so this decides the whole list. Destinations lead (the screen
    /// the word names), the two action rows follow, then commands, docs and
    /// finally chats, because an idle launcher is a menu, not a command
    /// dump (#2491).
    fn idle_rank(self) -> u8 {
        match self {
            PaletteKind::Surface => 0,
            // Actions sit with the destinations, under the screens.
            PaletteKind::Action | PaletteKind::NewTopic | PaletteKind::Favorite => 1,
            PaletteKind::Command | PaletteKind::UserCommand | PaletteKind::Channel => 2,
            PaletteKind::Docs | PaletteKind::Help => 3,
            PaletteKind::Session => 4,
            PaletteKind::Skill | PaletteKind::Model => 5,
            PaletteKind::Ask => 7,
            // Unreachable: an idle field is empty and empty text is not a sum.
            // The arm exists because every kind has to answer.
            PaletteKind::Calc => 7,
        }
    }
}

/// A screen or panel a palette row can open. Named here so neither frontend
/// can offer a destination the other cannot reach.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Surface {
    Usage,
    Files,
    Themes,
    Models,
    Sessions,
    Projects,
    Help,
    Skills,
    Profiles,
    MissionControl,
}

impl Surface {
    /// The row title: the bare command, which is also what the query is
    /// matched against. A screen and the command that opens it print one
    /// name, and it is the name the user already types (#2491).
    pub fn title(self) -> &'static str {
        match self {
            Surface::Usage => "/usage",
            Surface::Files => "session files",
            Surface::Themes => "/theme",
            Surface::Models => "/models",
            Surface::Sessions => "/sessions",
            Surface::Projects => "/projects",
            Surface::Help => "/help",
            Surface::Skills => "/skills",
            Surface::Profiles => "/profiles",
            Surface::MissionControl => "/mission-control",
        }
    }

    /// The muted line under the title: what opening the row actually shows.
    pub fn hint(self) -> &'static str {
        match self {
            Surface::Usage => "tokens, cost and context for this session",
            Surface::Files => "everything sent and received in this conversation",
            Surface::Themes => "pick the window's colours",
            Surface::Models => "every model the provider catalogue offers",
            Surface::Sessions => "the conversation rail",
            Surface::Projects => "group sessions and browse their tracked files",
            Surface::Help => "every key this client answers",
            Surface::Skills => "the saved workflows in skills/",
            Surface::Profiles => "switch the account the agent runs as",
            Surface::MissionControl => "jobs, runs and what they cost",
        }
    }

    /// The slash command that reaches this destination in the terminal.
    ///
    /// The session-files browser has no slash command: it is a view the
    /// terminal opens from its own key, so it answers `None` and the frontend
    /// opens the view itself rather than inventing a command that would fail.
    pub fn command(self) -> Option<&'static str> {
        match self {
            Surface::Usage => Some("/usage"),
            Surface::Files => None,
            Surface::Themes => Some("/theme"),
            Surface::Models => Some("/models"),
            Surface::Sessions => Some("/sessions"),
            Surface::Projects => Some("/projects"),
            Surface::Help => Some("/help"),
            Surface::Skills => Some("/skills"),
            Surface::Profiles => Some("/profiles"),
            Surface::MissionControl => Some("/mission-control"),
        }
    }

    /// Words that should find this destination without naming it.
    pub fn keywords(self) -> &'static str {
        match self {
            Surface::Usage => "cost tokens spend budget context ctx",
            Surface::Files => "attachments uploads downloads artifacts",
            Surface::Themes => {
                "theme themes colour color dark light palette appearance change switch open"
            }
            Surface::Models => "provider llm sonnet opus haiku switch",
            Surface::Sessions => "chats conversations history rail sidebar open close",
            Surface::Projects => "projects organizer groups sessions assign unassign files",
            Surface::Help => {
                "keys key bindings keyboard shortcuts controls commands what can i press"
            }
            Surface::Skills => "workflows recipes macros",
            Surface::Profiles => "accounts workspaces tenants switch",
            Surface::MissionControl => "rsi mc control jobs analytics dashboard",
        }
    }
}

/// Every destination the card offers, in a fixed order so the terminal and the
/// window cannot print different lists for the same empty query (#2458).
pub const SURFACES: &[Surface] = &[
    Surface::Sessions,
    Surface::Projects,
    Surface::Usage,
    Surface::Themes,
    Surface::Models,
    Surface::Help,
    Surface::Skills,
    Surface::Profiles,
    Surface::MissionControl,
];

/// True when a destination already prints this command as its row title, so
/// the card lists one row per destination instead of the same name twice
/// (#2491).
pub fn is_surface_command(name: &str) -> bool {
    SURFACES
        .iter()
        .any(|surface| surface.command() == Some(name))
}

/// The destination rows, built here rather than in each frontend, so a screen
/// one client can open is never offered by the other.
pub fn surface_items() -> Vec<PaletteItem> {
    SURFACES
        .iter()
        .map(|surface| {
            PaletteItem::new(
                surface.title(),
                surface.hint(),
                PaletteKind::Surface,
                PaletteAction::OpenSurface(*surface),
            )
            .with_keywords(surface.keywords())
        })
        .collect()
}

/// A messaging channel the agent can be reached on, and the shape of its setup.
///
/// The steps are the ones the `channels` skill documents, kept short enough to
/// read in a card row: what the channel needs before it can answer a message.
/// Nothing here reads the config or the network: the frontend knows which
/// channels are live and asks for the hint (#2462).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Channel {
    Telegram,
    Discord,
    Slack,
    WhatsApp,
    Trello,
}

impl Channel {
    /// Fixed order, so both frontends print the same five rows.
    pub const ALL: &'static [Channel] = &[
        Channel::Telegram,
        Channel::Discord,
        Channel::Slack,
        Channel::WhatsApp,
        Channel::Trello,
    ];

    /// The name the user types, and the word the query is matched on.
    pub fn name(self) -> &'static str {
        match self {
            Channel::Telegram => "Telegram",
            Channel::Discord => "Discord",
            Channel::Slack => "Slack",
            Channel::WhatsApp => "WhatsApp",
            Channel::Trello => "Trello",
        }
    }

    /// The credential the channel needs, in the order the setup asks for it.
    pub fn steps(self) -> &'static str {
        match self {
            Channel::Telegram => "bot token, enabled = true, restart",
            Channel::Discord => "bot token, channel ids, restart",
            Channel::Slack => "bot token, app token, restart",
            Channel::WhatsApp => "scan the QR, then enabled = true",
            Channel::Trello => "api key, member token, board",
        }
    }

    /// The page that documents this setup, for the docs row beside it.
    pub fn doc_path(self) -> &'static str {
        match self {
            Channel::Telegram => "/channels/telegram.html",
            Channel::Discord => "/channels/discord.html",
            Channel::Slack => "/channels/slack.html",
            Channel::WhatsApp => "/channels/whatsapp.html",
            Channel::Trello => "/channels/trello.html",
        }
    }

    /// Words that should find this channel without naming it.
    pub fn keywords(self) -> &'static str {
        match self {
            Channel::Telegram => "telegram tg bot botfather chat group message",
            Channel::Discord => "discord guild server chat bot",
            Channel::Slack => "slack workspace socket mode bot",
            Channel::WhatsApp => "whatsapp wa phone number qr pair",
            Channel::Trello => "trello board card list kanban",
        }
    }

    /// The line printed while the channel is not configured: what it takes,
    /// counted, so the card answers "how hard is this" before the user commits.
    /// True to the skill, and short enough for the terminal card (#2462).
    pub fn setup_hint(self) -> &'static str {
        match self {
            Channel::Telegram => {
                "Telegram is not set up: 3 steps, bot token from @BotFather, enabled = true, restart"
            }
            Channel::Discord => "Discord is not set up: 3 steps, bot token, channel ids, restart",
            Channel::Slack => "Slack is not set up: 3 steps, bot token, app token, restart",
            Channel::WhatsApp => "WhatsApp is not set up: 2 steps, scan the QR, enabled = true",
            Channel::Trello => "Trello is not set up: 3 steps, api key, member token, board",
        }
    }

    /// The channel a query names, if it names one. Matched on the name, or on a
    /// word long enough to be a real stem, so `telegram` and `tele` both find
    /// it while `telegraph` and a two letter prefix do not.
    fn named_in(query: &str) -> Option<Channel> {
        let query = query.to_lowercase();
        Channel::ALL.iter().copied().find(|channel| {
            let name = channel.name().to_lowercase();
            query.contains(&name)
                || query
                    .split_whitespace()
                    .any(|word| word.len() >= 4 && name.starts_with(word))
        })
    }
}

/// The setup rows: one per channel, titled with the channel's own name so the
/// same word that finds the docs page also finds the row that starts the setup.
pub fn channel_items() -> Vec<PaletteItem> {
    Channel::ALL
        .iter()
        .map(|channel| {
            PaletteItem::new(
                channel.name(),
                format!("set up: {}", channel.steps()),
                PaletteKind::Channel,
                PaletteAction::SetupChannel(*channel),
            )
            .with_keywords(channel.keywords())
        })
        .collect()
}

/// The hint printed under the field when the query names a channel that is not
/// live yet. `configured` is what the frontend read from the config, so a
/// channel that already answers messages gets no hint.
pub fn channel_hint(query: &str, configured: &[Channel]) -> Option<&'static str> {
    let channel = Channel::named_in(query)?;
    if configured.contains(&channel) {
        return None;
    }
    Some(channel.setup_hint())
}

/// The calculator answer as a row.
///
/// It is built outside the ranked list because it is not a catalogue entry:
/// the query *is* the calculation, so there is nothing to score and nothing
/// to filter. The expression rides in the subtitle as the receipt, so the user
/// sees what was answered rather than a bare number.
fn calc_row(expression: &str, answer: &str) -> PaletteRow {
    PaletteRow {
        item: PaletteItem {
            title: format!("= {answer}"),
            subtitle: format!("{expression} · enter copies"),
            kind: PaletteKind::Calc,
            keywords: String::new(),
            description: String::new(),
            action: PaletteAction::Calc {
                answer: answer.to_string(),
            },
        },
        score: 0,
    }
}

/// What picking a row does. The frontend applies it; this module only names it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum PaletteAction {
    RunSlash(&'static str),
    OpenSurface(Surface),
    /// Show the sidebar. Repeating the action leaves it open.
    OpenSidebar,
    /// Hide the sidebar without changing unrelated frontend state.
    CloseSidebar,
    /// A session id, held as `u128` so this module needs no uuid dependency.
    /// The frontend converts it back with `Uuid::from_u128`.
    OpenSession(u128),
    SwitchModel {
        provider: String,
        model: String,
    },
    RunSkill(String),
    RunUserCommand(String),
    /// Start the guided setup for a messaging channel. The frontend sends the
    /// instruction, so the work happens in the conversation the user is
    /// already in and the config write goes through the normal gate (#2462).
    SetupChannel(Channel),
    /// A documentation page or section, held as the path the sitemap
    /// publishes. Live index hits keep their `#section` fragment (#3471).
    /// Owned because live hits arrive as runtime strings, not compiled-in
    /// literals. The frontends compose the URL with `ui_core::docs::url`, so
    /// the host lives in one place.
    OpenDocs(String),
    /// The miss row's action: start a fresh session and send the typed text
    /// as its first request (#2482). The frontend funnels it through its own
    /// submit seam, so no second session-creation path exists.
    Ask(String),
    /// Arm the card as a session picker for a new topic: the same card, its
    /// field empty, listing only conversations (#2482).
    NewTopic,
    /// The conversation picked in the picker: the frontend opens its own
    /// topic dialog under it, the same one its key or menu item already
    /// walks (#2482).
    NewTopicOn(u128),
    /// Arm the card as a session picker for a favorite: same card, same
    /// empty field (#2487).
    Favorite,
    /// The conversation picked in the favorite picker: the frontend runs
    /// its own pin toggle on it, the same one its rail button walks (#2487).
    FavoriteToggle(u128),
    /// Arm the card as a session picker for grouping: the conversation the
    /// pick names is the holder, and the frontend's own group topics modal
    /// attaches the existing conversations under it (#2713).
    GroupTopics,
    /// The conversation picked in the group picker: the frontend opens the
    /// group topics modal it already reaches from a rail row's right-click
    /// menu (#2713).
    GroupTopicsOn(u128),
    /// Start a split with the layout the row names: the frontend walks the
    /// same door its chord and its row menu walk, from the pane holding the
    /// caret (#2712).
    BeginSplit(crate::ui_core::split::Layout),
    /// Start dictating a message: the frontend hands the job to the composer
    /// the keyboard owns, the same call the microphone's click and its chord
    /// make (#3044).
    ///
    /// Window-only, because the microphone is part of the composer and the
    /// terminal dictates through `/whisper` instead.
    ToggleDictation,
    /// Copy the calculator's answer. The expression stays in the row's own
    /// subtitle, so the payload is only what the clipboard receives.
    Calc {
        answer: String,
    },
    /// A remote-crab row (#3250): the frontend walks the same handler the
    /// rail's list of crabs walks for that job.
    ///
    /// Window-only, and only with `[gui] instance_rail` on: the crabs are a
    /// window feature, so the terminal never lists these rows.
    Crab(CrabPick),
}

/// What a remote-crab row asks for. A crab is named by its `host_id`, the
/// identity the window's instance store keys it by.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum CrabPick {
    /// Talk to that crab; `None` is this machine's own.
    Switch(Option<String>),
    /// Open the pairing card for a new crab.
    Pair,
    /// Forget that crab: its pairing goes, and the window goes home first
    /// when it held it.
    Forget(String),
    /// Open the card where that crab's new address is pasted.
    Repoint(String),
}

/// Why the card is armed as a session picker. The purpose decides what a
/// picked conversation does (#2486, #2487).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PickFor {
    /// The pick names the conversation for the topic dialog.
    NewTopic,
    /// The pick pins the conversation to the top of the rail.
    Favorite,
    /// The pick names the conversation that holds the topics the group modal
    /// attaches under it (#2713).
    GroupTopics,
}

/// The one sentence a frontend prints while the card is armed, so both
/// surfaces say the same thing and neither keeps a second copy (#2711).
///
/// The pick is a list of conversations with an empty field, which reads as
/// the ordinary card unless the field names the job. Each sentence is short
/// enough to sit in one field line at the narrowest card width.
pub fn pick_prompt(purpose: PickFor) -> &'static str {
    match purpose {
        PickFor::NewTopic => "pick the session that gets the new topic",
        PickFor::Favorite => "pick the session to pin to the top",
        PickFor::GroupTopics => "pick the session that holds the topics",
    }
}

/// One pickable row, already flat: the frontend paints it and nothing else.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PaletteItem {
    /// The line the eye reads and the field matches first.
    pub title: String,
    /// The muted line under the title: the command's own description, the
    /// provider for a model, the directory for a session.
    pub subtitle: String,
    pub kind: PaletteKind,
    /// Words that should find this row without being in its title. Weighted
    /// below the title, so a real name match always wins.
    pub keywords: String,
    /// Longer prose searched under stricter limits than names and keywords.
    /// Skill descriptions live here instead of being duplicated as keywords.
    pub description: String,
    pub action: PaletteAction,
}

impl PaletteItem {
    pub fn new(
        title: impl Into<String>,
        subtitle: impl Into<String>,
        kind: PaletteKind,
        action: PaletteAction,
    ) -> Self {
        Self {
            title: title.into(),
            subtitle: subtitle.into(),
            kind,
            keywords: String::new(),
            description: String::new(),
            action,
        }
    }

    /// Add the words that should find this row by meaning rather than by name.
    pub fn with_keywords(mut self, keywords: &str) -> Self {
        self.keywords = keywords.to_string();
        self
    }

    /// Add prose separately so the matcher can bound its contribution.
    pub fn with_description(mut self, description: &str) -> Self {
        self.description = description.to_string();
        self
    }
}

/// Domain words mapped onto the command that does the work. The left side is
/// what a user types when they do not know the command's name.
const KEYWORDS: &[(&str, &str)] = &[
    (
        "terminal voice local voice mic microphone dictation speech transcribe audio stt tts record",
        "/whisper",
    ),
    ("update upgrade latest version release", "/evolve"),
    (
        "rsi mc control analytics inbox dashboard",
        "/mission-control",
    ),
    (
        "commands keys key bindings keyboard shortcuts controls help what can you do",
        "/help",
    ),
    ("new session new conversation fresh start topic", "/new"),
    (
        "channels telegram discord slack whatsapp trello connect setup bot",
        "/channels",
    ),
    ("cost tokens spend budget context ctx", "/usage"),
    (
        "compact trim context window summarise summarize",
        "/compact",
    ),
    ("model provider llm sonnet opus haiku", "/models"),
    (
        "theme themes colour color dark light palette appearance change switch",
        "/theme",
    ),
    (
        "settings preferences config configuration agent memory keys credentials approval redaction notifications",
        "/settings",
    ),
    ("chat conversation history resume reopen", "/sessions"),
    ("skill workflow recipe", "/skills"),
    ("profile account workspace switch", "/profiles"),
];

/// Lines printed when nothing matches. Short, PG, aimed at the query or at the
/// crab, never at the user, and under 80 characters each.
const ROASTS: &[&str] = &[
    "Nothing. Not even the crab could pretend that matched.",
    "Zero hits. Bold query, terrible result.",
    "The index looked, sighed, and found nothing.",
    "No match. Try fewer letters and more hope.",
    "That query found dust. Impressive dust, but dust.",
    "Nothing here answers to that. The crab checked twice.",
    "Empty. The search equivalent of a fridge at 3am.",
    "Nope. Even fuzzy matching has standards.",
];

/// The chord that opens the card, as plain booleans so neither frontend has
/// to translate its own key type into the other's. `alt+space` is the one
/// every platform can send and every finger can reach; `cmd-k` stays as the
/// window's alias, and on macOS the command key arrives as `platform`
/// (#2458, #2491). A terminal names space `space`, the window names it the
/// same way, so both spellings are accepted here.
pub fn opens(alt: bool, platform: bool, key: &str) -> bool {
    (alt && (key == " " || key.eq_ignore_ascii_case("space")))
        || (platform && key.eq_ignore_ascii_case("k"))
}

/// The Seeker's chord as it is printed on screen: the default one, alt+space,
/// on every platform. Cmd+K still opens the card on a Mac and Ctrl+K still
/// opens it elsewhere, but an alias is not what a footer should teach. Help and
/// the usage and files footers already name alt+space, so this label now agrees
/// with them (#2894).
///
/// The label lives here, beside the predicate, so the hint a user clicks can
/// never drift from a chord the handler answers.
pub fn seeker_chord_label() -> &'static str {
    "alt+space"
}

/// The chord that opens the card in a terminal. Alt arrives there as the ESC
/// prefix, which crossterm reports as the ALT modifier on the space event, so
/// `alt+space` reaches this gate intact; the ctrl byte-collision hack of
/// #2463 is retired because the chord no longer needs it (#2491). macOS can
/// encode Option+Space as NBSP, sometimes without the ALT modifier (#2558).
pub fn opens_in_terminal(alt: bool, key: &str) -> bool {
    (alt && (key == " " || key.eq_ignore_ascii_case("space"))) || key == "\u{a0}"
}

/// The line to print when the query matched nothing. Chosen by a hash of the
/// query, so the same query always gets the same line and the card does not
/// flicker while the user keeps typing.
pub fn roast(query: &str) -> &'static str {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in query.trim().to_lowercase().as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    ROASTS[(hash % ROASTS.len() as u64) as usize]
}

/// The keywords for one command, or empty when it has none.
pub fn keywords_for(command: &str) -> &'static str {
    KEYWORDS
        .iter()
        .find(|(_, name)| *name == command)
        .map(|(words, _)| *words)
        .unwrap_or("")
}

/// The words a command row carries in the window, which differ from the
/// terminal's where the same name means two things (#3044).
///
/// `/whisper` is the terminal's microphone: with no composer there, speaking
/// goes to a clipboard instead. The window has a microphone of its own in the
/// composer row, so here `/whisper` is only the clipboard flow and the words
/// that name the microphone must not land on it. Otherwise typing `mic` in
/// Seeker reaches the wrong feature, which is how a wired control still reads
/// as unwired.
pub fn window_keywords_for(command: &str) -> &'static str {
    match command {
        "/whisper" => "whisper clipboard paste anywhere transcribe audio file",
        other => keywords_for(other),
    }
}

/// Short exact words that are real app vocabulary rather than stray letters.
const SHORT_TOKENS: &[&str] = &[
    "a2a", "acp", "ai", "api", "cd", "ci", "cli", "ctx", "db", "dns", "doc", "fs", "gif", "go",
    "gui", "io", "js", "key", "llm", "ls", "mc", "mcp", "new", "pdf", "pr", "qa", "rsi", "rtk",
    "sdk", "sql", "ssh", "ssl", "stt", "tls", "tts", "tui", "ui", "url", "vps", "xml",
];

const MIN_EXACT_CHARS: usize = 3;
const MIN_PREFIX_CHARS: usize = 4;
const SKILL_DESCRIPTION_WORDS: usize = 12;
/// A session is named only by its title, so a word of four or more characters
/// may land inside one title word and still find it. The tier sits below a
/// whole-word keyword or subtitle hit, so a mid-word guess never outranks a
/// field that actually says the word.
const TITLE_SUBSTRING_POINTS: u16 = 450;
const PHRASE_ABBREVIATIONS: &[(&str, &[&str])] = &[("gst", &["git", "status"])];
/// A generic intent can name more than one docs page. Keep the established
/// destination when a newer page also carries the same word.
const DOC_INTENT_PRIORITIES: &[(&str, &str)] = &[("automation", "/features/cron-jobs.html")];

/// Score one candidate against normalized intent groups. Every required group
/// must land on one whole candidate word or on an explicit phrase alias.
/// Bounded abbreviations never hop across words or fields.
pub fn score(query: &str, item: &PaletteItem) -> Option<u16> {
    score_normalized(&NormalizedQuery::parse(query), item)
}

fn score_normalized(query: &NormalizedQuery, item: &PaletteItem) -> Option<u16> {
    if query.is_empty() {
        return Some(0);
    }

    let title = field_tokens(&item.title);
    let command = if matches!(
        item.kind,
        PaletteKind::Command | PaletteKind::Surface | PaletteKind::UserCommand
    ) && item.title.starts_with('/')
    {
        title.clone()
    } else {
        Vec::new()
    };
    let keywords = field_tokens(&item.keywords);
    let subtitle = field_tokens(&item.subtitle);
    let description = field_tokens(&item.description);
    // Both frontends show a skill's full description as its subtitle. Treat
    // that duplicate as the same bounded prose, not as a stronger keyword
    // field that can reintroduce matches the description limit rejected.
    let skill_prose = item.kind == PaletteKind::Skill;
    // A session carries its name in the title alone, and that name is not
    // always a whole word: `proxy` has to find `OCProxy`. Every other kind
    // keeps whole-word title matching, because its keywords and its subtitle
    // already carry the intent and a mid-word guess there is only noise.
    let title_substring = if item.kind == PaletteKind::Session {
        TITLE_SUBSTRING_POINTS
    } else {
        0
    };
    let fields = [
        (&command, 1100u16, false, false),
        (&title, 1000, false, false),
        (&title, title_substring, false, true),
        (&keywords, 700, false, false),
        (
            &subtitle,
            if skill_prose { 150 } else { 500 },
            skill_prose,
            !skill_prose,
        ),
        (&description, 150, true, false),
    ];

    let mut total = 0u16;
    for group in query.groups() {
        let mut best = None;
        for (tokens, weight, is_prose, allow_substring) in &fields {
            // A zero weight switches a field off for this item kind.
            if *weight == 0 {
                continue;
            }
            if *is_prose && (item.kind != PaletteKind::Skill || query.groups().len() < 2) {
                continue;
            }
            // Legacy multiword abbreviations are explicit aliases, never a
            // loose subsequence through unrelated words.
            if !*is_prose && tokens.len() > 1 {
                for (abbreviation, phrase) in PHRASE_ABBREVIATIONS {
                    let same_phrase = tokens.iter().map(String::as_str).eq(phrase.iter().copied());
                    if same_phrase && group.iter().any(|word| word.as_str() == *abbreviation) {
                        let points = weight.saturating_add(60);
                        best = Some(best.map_or(points, |old: u16| old.max(points)));
                    }
                }
            }
            for (index, candidate) in tokens.iter().enumerate() {
                if *is_prose && index >= SKILL_DESCRIPTION_WORDS {
                    continue;
                }
                for alternative in group {
                    if let Some(bonus) = token_bonus(alternative, candidate, *allow_substring) {
                        let points = weight.saturating_add(bonus);
                        best = Some(best.map_or(points, |old: u16| old.max(points)));
                    }
                }
            }
        }
        total = total.saturating_add(best?);
    }
    if let PaletteAction::OpenDocs(path) = &item.action
        && DOC_INTENT_PRIORITIES.iter().any(|(intent, priority_path)| {
            path.as_str() == *priority_path
                && query.groups().iter().flatten().any(|token| token == intent)
        })
    {
        total = total.saturating_add(400);
    }
    Some(total)
}

/// Exact short app words are allowed. Other short words must grow to four
/// characters before they can abbreviate the start of a candidate word.
fn token_bonus(query: &str, candidate: &str, allow_substring: bool) -> Option<u16> {
    if query == candidate {
        let chars = query.chars().count();
        return (chars >= MIN_EXACT_CHARS || SHORT_TOKENS.contains(&query)).then_some(200);
    }
    if query.chars().count() >= MIN_PREFIX_CHARS
        && candidate.chars().count() >= MIN_PREFIX_CHARS
        && candidate.starts_with(query)
    {
        return Some(80);
    }
    if allow_substring && query.chars().count() >= 4 && candidate.contains(query) {
        return Some(50);
    }
    bounded_abbreviation(query, candidate).then_some(25)
}

fn bounded_abbreviation(query: &str, candidate: &str) -> bool {
    if query.chars().count() < 4 || query == candidate {
        return false;
    }
    if query.chars().next() != candidate.chars().next() {
        return false;
    }
    let mut remaining = candidate.chars();
    query
        .chars()
        .all(|needle| remaining.by_ref().any(|character| character == needle))
}
/// One ranked row, ready to paint.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PaletteRow {
    pub item: PaletteItem,
    pub score: u16,
}

/// The card's whole state: the query, the armed row, the scroll offset and the
/// items the frontend handed over when it opened.
#[derive(Clone, Debug)]
pub struct PaletteState {
    /// The query and its caret. The editing engine is shared with the name
    /// prompts, so the chords that work in one work in the other (#2892).
    field: TextField,
    /// Index into `visible()`, not into `items`: the list is re-ranked on every
    /// keystroke, so a raw index would arm a different row than the one the
    /// user is looking at.
    cursor: Option<usize>,
    scroll: usize,
    items: Vec<PaletteItem>,
    /// Armed by the create-topic or favorite row: the card becomes a session
    /// picker, its field empty, conversations only (#2482, #2486, #2487).
    pick: Option<PickFor>,
    /// A kind chip pressed on the card: only rows of that kind print
    /// (#2491). None means no chip, the default.
    kind_filter: Option<PaletteKind>,
    /// When the card opened: the idle suggestions hold for
    /// `IDLE_REVEAL_DELAY` after this, so the first paint stays clean (#2491).
    opened_at: Instant,
}

/// How many rows the card prints. A list longer than this is scrolled, not
/// rendered: the card is a launcher, not a catalogue.
pub const MAX_ROWS: usize = 60;

/// How many live docs sections one query may add (#3471). The site's index
/// answers with up to 20 hits; the card keeps the best few and the
/// catalogue keeps every row it already had.
const LIVE_DOCS_MAX: usize = 8;

/// Rows one Seeker page shows (#2520): the results card clips at 480px,
/// which fits about seven rows. Arrows, the wheel and PageUp/PageDown all
/// pass it as the move_by page, and the GUI prints exactly this slice of
/// the filtered list, so keys, wheel and render walk the same window.
pub const SEEKER_PAGE: usize = 7;

/// The idle suggestions wait this long after the card opens, so the first
/// paint is the field and the placeholder alone. Apple shows its shortcuts
/// only after a beat; we do the same (#2491).
pub const IDLE_REVEAL_DELAY: Duration = Duration::from_secs(3);

impl PaletteState {
    pub fn new(items: Vec<PaletteItem>) -> Self {
        // Opening the card is the moment the live docs index may be missing
        // or stale: kick the background refresh, never wait on it (#3471).
        super::docs_index::kick_refresh();
        Self {
            field: TextField::new(),
            cursor: None,
            scroll: 0,
            items,
            pick: None,
            kind_filter: None,
            opened_at: Instant::now(),
        }
    }

    /// The card re-armed as a session picker: the field starts empty and
    /// every conversation prints until typing narrows the list (#2482).
    pub fn picking(purpose: PickFor, items: Vec<PaletteItem>) -> Self {
        Self {
            field: TextField::new(),
            cursor: None,
            scroll: 0,
            items,
            pick: Some(purpose),
            kind_filter: None,
            opened_at: Instant::now(),
        }
    }

    /// The field itself, for the callers that hand it to the shared editing
    /// engine instead of going through the palette's own wrappers (#2892).
    /// Public because the window is its own crate: `pub(crate)` here would
    /// stop at the library boundary and the card could not reach it.
    pub fn field_mut(&mut self) -> &mut TextField {
        &mut self.field
    }

    pub fn query(&self) -> &str {
        self.field.text()
    }

    /// The insertion point as a character offset into [`PaletteState::query`].
    pub fn caret(&self) -> usize {
        self.field.caret()
    }

    /// Move by whole characters and clamp at both ends. With a selection, an
    /// ordinary arrow collapses to its near edge, as the composer does.
    /// Movement alone never re-ranks the result list (#2534).
    pub fn move_caret(&mut self, delta: isize) {
        self.field.move_caret(delta);
    }

    /// Move to an absolute character offset and collapse any selection.
    /// Home, End and mouse clicks use the same clamped landing rule.
    pub fn move_caret_to(&mut self, offset: usize) {
        self.field.move_caret_to(offset);
    }

    /// Move by the same word boundaries as the composer. The engine stores
    /// chars, while the shared word walk speaks bytes, so convert at the seam.
    pub fn move_caret_word(&mut self, delta: isize) {
        self.field.move_caret_word(delta);
    }

    /// Extend a selection to an absolute character offset. The first call
    /// anchors at the current caret; later calls keep that anchor, including
    /// when the direction reverses (#2534).
    pub fn select_to(&mut self, offset: usize) {
        self.field.select_to(offset);
    }

    /// Extend the selection by one composer word boundary. The original
    /// anchor survives repeated presses and direction reversals (#2534).
    pub fn select_word_to(&mut self, delta: isize) {
        self.field.select_word_to(delta);
    }

    /// Select the whole query, ready for copy, cut, or replacement typing.
    pub fn select_all(&mut self) {
        self.field.select_all();
    }

    /// Drop the selection without moving the caret or touching the ranking.
    pub fn collapse(&mut self) {
        self.field.collapse();
    }

    /// Selected character offsets in ascending order. An empty selection is
    /// no selection, so editing falls back to the caret.
    pub fn selection(&self) -> Option<(usize, usize)> {
        self.field.selection()
    }

    /// The selected text without changing anything, for copy.
    pub fn selected_text(&self) -> Option<&str> {
        self.field.selected_text()
    }

    /// Text slices before the caret or selection, inside the selection, and
    /// after it. With no selection the middle slice is empty and the split is
    /// the caret, which lets a frontend paint all three without UTF-8 math.
    pub fn render_spans(&self) -> (&str, &str, &str) {
        self.field.render_spans()
    }

    pub fn cursor(&self) -> Option<usize> {
        self.cursor
    }

    pub fn scroll(&self) -> usize {
        self.scroll
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Whether a session-pick purpose is armed: the chips hide while it is,
    /// because a narrowed conversation list has no kinds to filter (#2491).
    pub fn pick(&self) -> Option<PickFor> {
        self.pick
    }

    /// The kind chip the card is narrowed to, if any (#2491).
    pub fn kind_filter(&self) -> Option<PaletteKind> {
        self.kind_filter
    }

    /// Press or release a kind chip. The list reshapes under the cursor, so
    /// the cursor disarms and the best row of the narrowed list becomes the
    /// one Enter acts on.
    pub fn set_kind_filter(&mut self, kind: Option<PaletteKind>) {
        self.kind_filter = kind;
        self.cursor = None;
        self.scroll = 0;
    }

    /// Arm a row by its index in [`PaletteState::visible`], clamped to the
    /// list. A click uses this, so the row it landed on is the row Enter and
    /// the arrows then work from.
    pub fn arm(&mut self, row: usize) {
        let len = self.visible().len();
        if len == 0 {
            self.cursor = None;
            return;
        }
        self.cursor = Some(row.min(len - 1));
    }

    /// Swap the row catalog while the card stays open, keeping the query and
    /// caret. The Seeker's deep search rebuilds the conversation rows when
    /// content hits land (#2721); the armed row and scroll re-clamp to the new
    /// list so neither points past it. A refresh is not a typed edit, so it
    /// keeps the user's place instead of disarming it.
    pub fn refresh_items(&mut self, items: Vec<PaletteItem>) {
        self.items = items;
        let len = self.visible().len();
        self.cursor = match self.cursor {
            Some(ix) if len > 0 => Some(ix.min(len - 1)),
            _ => None,
        };
        self.scroll = self.scroll.min(len.saturating_sub(1));
    }

    /// Drop the armed row and return the list to its first page. Every real
    /// edit does this, so a keystroke can never leave the cursor pointing at
    /// a row that no longer matches (#2534).
    fn reset_rows(&mut self) {
        self.cursor = None;
        self.scroll = 0;
    }

    /// Insert text at the caret, replacing any selection. Paste uses the same
    /// path as typing, so both frontends inherit identical editing (#2534).
    pub fn insert_text(&mut self, text: &str) {
        if self.field.insert_text(text) {
            self.reset_rows();
        }
    }

    /// A typed character inserts at the caret rather than always appending.
    pub fn type_char(&mut self, c: char) {
        if self.field.type_char(c) {
            self.reset_rows();
        }
    }

    /// Remove the selection, if one exists. Returns without touching the
    /// ranking when there is nothing to delete.
    pub fn delete_selection(&mut self) {
        if self.field.delete_selection() {
            self.reset_rows();
        }
    }

    /// Remove and return the selected text, for cut. Copy uses
    /// [`PaletteState::selected_text`] and leaves the query alone.
    pub fn take_selected_text(&mut self) -> Option<String> {
        let taken = self.field.take_selected_text();
        if taken.is_some() {
            self.reset_rows();
        }
        taken
    }

    pub fn backspace(&mut self) {
        if self.field.backspace() {
            self.reset_rows();
        }
    }

    /// Delete the character after the caret, or the whole selection.
    pub fn delete_forward(&mut self) {
        if self.field.delete_forward() {
            self.reset_rows();
        }
    }

    /// Delete back to the previous composer word boundary.
    pub fn delete_word_back(&mut self) {
        if self.field.delete_word_back() {
            self.reset_rows();
        }
    }

    /// Delete forward through the next composer word boundary.
    pub fn delete_word_forward(&mut self) {
        if self.field.delete_word_forward() {
            self.reset_rows();
        }
    }

    /// Clear the query but keep the card open. Esc closes the card, so this is
    /// the key that clears the field without leaving.
    pub fn clear(&mut self) {
        self.field.clear();
        self.cursor = None;
        self.scroll = 0;
    }

    /// Move the highlight. The first press arms the top row, so the arrows work
    /// from the field without a click first. `visible` is bounded, so the
    /// cursor can never point past the last printed row.
    pub fn move_by(&mut self, delta: i32, page: usize) {
        let len = self.visible().len();
        if len == 0 {
            self.cursor = None;
            return;
        }
        let current = self.cursor;
        let next = match current {
            None => {
                if delta < 0 {
                    len - 1
                } else {
                    0
                }
            }
            Some(ix) => {
                let moved = ix as i32 + delta;
                moved.clamp(0, len as i32 - 1) as usize
            }
        };
        self.cursor = Some(next);
        self.scroll = keep_in_view(self.scroll, next, page);
    }

    /// The rows the card prints, best first. Deterministic: score, then kind,
    /// then title, so two frontends cannot disagree about the order. With
    /// nothing typed the kind step is the idle rank instead: destinations
    /// lead, commands follow, chats last (#2491).
    /// Whether the idle suggestions may print yet: the card has been open
    /// for `IDLE_REVEAL_DELAY` with nothing typed and no picker armed. The
    /// frontends gate the idle block on this; the ranker stays clock-free so
    /// its tests stay deterministic (#2491).
    pub fn idle_ready(&self, now: Instant) -> bool {
        self.field.text().trim().is_empty()
            && self.pick.is_none()
            && now.duration_since(self.opened_at) >= IDLE_REVEAL_DELAY
    }

    pub fn visible(&self) -> Vec<PaletteRow> {
        let normalized = NormalizedQuery::parse(self.field.text());
        let idle = self.field.text().trim().is_empty();
        let mut rows: Vec<PaletteRow> = self
            .items
            .iter()
            .filter_map(|item| {
                // Picker mode lists conversations only: the field starts
                // empty, so the whole rail prints until typing narrows it
                // (#2482).
                if self.pick.is_some() && item.kind != PaletteKind::Session {
                    return None;
                }
                // Help-key knowledge is searchable, not part of the idle menu.
                if idle && item.kind == PaletteKind::Help {
                    return None;
                }
                // A pressed chip drops every row of another kind (#2491).
                if let Some(wanted) = self.kind_filter
                    && item.kind != wanted
                {
                    return None;
                }
                let mut item = item.clone();
                // A pick names the conversation for the armed purpose: the
                // topic dialog or the pin toggle, never opening the chat
                // (#2482, #2486, #2487).
                if let Some(purpose) = self.pick
                    && let PaletteAction::OpenSession(id) = item.action
                {
                    item.action = match purpose {
                        PickFor::NewTopic => PaletteAction::NewTopicOn(id),
                        PickFor::Favorite => PaletteAction::FavoriteToggle(id),
                        PickFor::GroupTopics => PaletteAction::GroupTopicsOn(id),
                    };
                }
                score_normalized(&normalized, &item).map(|score| PaletteRow { item, score })
            })
            .collect();
        // Live docs sections join the typed card (#3471): the catalogue
        // knows pages, the site's own index knows the section inside the
        // page. The floor puts a hit in the keyword band, above subtitle
        // and description matches but never above a title match; a hit
        // whose own title matches keeps the higher score. No index loaded
        // means no hits, and the card stays exactly what it was offline.
        if !idle
            && self.pick.is_none()
            && matches!(self.kind_filter, None | Some(PaletteKind::Docs))
        {
            for (rank, hit) in super::docs_index::search(self.field.text())
                .iter()
                .take(LIVE_DOCS_MAX)
                .enumerate()
            {
                if rows.iter().any(|row| {
                    matches!(&row.item.action, PaletteAction::OpenDocs(path) if path == &hit.path)
                }) {
                    continue;
                }
                let item = PaletteItem::new(
                    hit.title.clone(),
                    hit.breadcrumbs.clone(),
                    PaletteKind::Docs,
                    PaletteAction::OpenDocs(hit.path.clone()),
                );
                let floor = 700 + ((LIVE_DOCS_MAX - rank) as u16) * 4;
                let score = score_normalized(&normalized, &item).unwrap_or(0).max(floor);
                rows.push(PaletteRow { item, score });
            }
        }
        // Which kind rank decides: the typed card ranks actions first, the
        // idle card leads with destinations (#2491).
        let kind_rank = |k: PaletteKind| if idle { k.idle_rank() } else { k.rank() };
        rows.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then(kind_rank(a.item.kind).cmp(&kind_rank(b.item.kind)))
                .then(
                    a.item
                        .title
                        .to_lowercase()
                        .cmp(&b.item.title.to_lowercase()),
                )
        });
        // The idle card trades the brain and compact commands for the
        // surfaces that already carry them (usage, mission control); the
        // reveal stays the full default list, curated, so nothing the old
        // card showed goes missing (#2491). Every state shares one cap.
        if idle && self.pick.is_none() && self.kind_filter.is_none() {
            rows.retain(|row| {
                !(row.item.kind == PaletteKind::Command
                    && matches!(row.item.title.as_str(), "/brain" | "/compact"))
            });
        }
        // A field that is pure arithmetic is a calculator, not a search: the
        // answer prints above every row and Enter copies it. Inserting it
        // here, before the miss is measured, is what keeps a sum from
        // offering a fresh session: the card has an answer, so there is
        // nothing to apologise for. A picker and a pressed chip keep their own
        // meaning and never grow a calc row.
        if self.pick.is_none() && self.kind_filter.is_none() && !idle {
            let typed = self.field.text();
            if let Some(answer) = super::calc::evaluate(typed) {
                rows.insert(0, calc_row(typed.trim(), &answer));
            }
        }
        // Only a genuine miss offers Ask Crab. Useful local answers stand on
        // their own; a fresh session still receives the exact original text,
        // not normalized tokens (#2482, #2553).
        let offer_ask =
            rows.is_empty() && !idle && self.pick.is_none() && self.kind_filter.is_none();
        rows.truncate(MAX_ROWS);
        if offer_ask {
            let query = self.field.text().to_string();
            rows.push(PaletteRow {
                item: PaletteItem {
                    title: query.clone(),
                    subtitle: roast(&query).to_string(),
                    kind: PaletteKind::Ask,
                    keywords: String::new(),
                    description: String::new(),
                    action: PaletteAction::Ask(query),
                },
                score: 0,
            });
        }
        rows
    }

    /// The row Enter acts on: the armed one, or the best match when the user
    /// has not stepped into the list yet.
    pub fn selected(&self) -> Option<PaletteRow> {
        let rows = self.visible();
        match self.cursor {
            Some(ix) => rows.get(ix).cloned(),
            None => rows.first().cloned(),
        }
    }
}

/// Scroll the window so `row` is inside it, keeping the card's height as the
/// visible slice.
fn keep_in_view(scroll: usize, row: usize, page: usize) -> usize {
    let page = page.max(1);
    if row < scroll {
        row
    } else if row >= scroll + page {
        row + 1 - page
    } else {
        scroll
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_core::docs_index;

    fn command(name: &'static str) -> PaletteItem {
        PaletteItem::new(
            name,
            "a command",
            PaletteKind::Command,
            PaletteAction::RunSlash(name),
        )
        .with_keywords(keywords_for(name))
    }

    fn item(title: &str, kind: PaletteKind) -> PaletteItem {
        PaletteItem::new(title, "", kind, PaletteAction::OpenSurface(Surface::Help))
    }

    fn action(action: PaletteAction) -> PaletteItem {
        crate::ui_core::actions::items()
            .into_iter()
            .find(|item| item.action == action)
            .expect("shared action")
    }

    /// The real catalog shape, with deterministic sessions and skills instead
    /// of reading the developer's skill directory or conversation database.
    fn realistic_items(client: crate::ui_core::help_keys::HelpClient) -> Vec<PaletteItem> {
        let mut items: Vec<PaletteItem> = crate::ui_core::commands::SLASH_COMMANDS
            .iter()
            .filter(|cmd| !is_surface_command(cmd.name))
            .map(|cmd| {
                PaletteItem::new(
                    cmd.name,
                    cmd.description,
                    PaletteKind::Command,
                    PaletteAction::RunSlash(cmd.name),
                )
                .with_keywords(keywords_for(cmd.name))
            })
            .collect();
        items.extend(surface_items());
        items.extend(crate::ui_core::help_keys::seeker_items(client));
        items.extend(crate::ui_core::docs::items());
        items.extend(channel_items());
        items.extend(crate::ui_core::actions::items());
        for (name, description) in [
            (
                "/drop-release",
                "Research draft publish release commits contributors changelog notes version assets then change theme and open sidebar",
            ),
            (
                "/mutation-test-verify",
                "Mutation test Rust changes plant anchored mutants run scoped tests before merge then change theme and open sidebar",
            ),
        ] {
            items.push(
                PaletteItem::new(
                    name,
                    description,
                    PaletteKind::Skill,
                    PaletteAction::RunSkill(name.to_string()),
                )
                .with_keywords("skill workflow recipe")
                .with_description(description),
            );
        }
        for (id, title) in [
            (1, "git status"),
            (2, "Theme rollout"),
            (3, "Sidebar copy review"),
            (4, "Telegram setup"),
        ] {
            items.push(PaletteItem::new(
                title,
                "2026-11-05 12:00",
                PaletteKind::Session,
                PaletteAction::OpenSession(id),
            ));
        }
        items
    }

    fn realistic_rows(
        client: crate::ui_core::help_keys::HelpClient,
        query: &str,
    ) -> Vec<PaletteRow> {
        let mut state = PaletteState::new(realistic_items(client));
        state.insert_text(query);
        state.visible()
    }

    fn realistic_actions(
        client: crate::ui_core::help_keys::HelpClient,
        query: &str,
    ) -> Vec<PaletteAction> {
        realistic_rows(client, query)
            .into_iter()
            .map(|row| row.item.action)
            .collect()
    }

    fn assert_realistic_destinations(rows: &[PaletteRow], query: &str, theme: bool) {
        let (surface, help, docs) = if theme {
            (
                PaletteAction::OpenSurface(Surface::Themes),
                "/help Themes: choose the palette",
                PaletteAction::OpenDocs("/features/themes.html".to_string()),
            )
        } else {
            (
                PaletteAction::OpenSurface(Surface::Sessions),
                "/help List sessions",
                PaletteAction::OpenDocs("/features/sessions.html".to_string()),
            )
        };
        assert!(
            rows.iter().any(|row| row.item.action == surface),
            "{query} missed {surface:?}: {rows:?}"
        );
        assert!(
            rows.iter().any(|row| row.item.title == help),
            "{query} missed {help}: {rows:?}"
        );
        assert!(
            rows.iter().any(|row| row.item.action == docs),
            "{query} missed {docs:?}: {rows:?}"
        );
        assert!(
            rows.iter().all(|row| row.item.kind != PaletteKind::Skill),
            "{query} leaked skill prose: {rows:?}"
        );
    }

    #[test]
    fn realistic_theme_queries_keep_surface_help_and_docs() {
        for client in [
            crate::ui_core::help_keys::HelpClient::Tui,
            crate::ui_core::help_keys::HelpClient::Gui,
        ] {
            for query in [
                "/theme",
                "themes",
                "appearance",
                "How do I change themes?",
                "change theme/appearance",
                "open theme",
                "\"change themes!\"",
            ] {
                let rows = realistic_rows(client, query);
                assert_eq!(
                    rows.first().map(|row| &row.item.action),
                    Some(&PaletteAction::OpenSurface(Surface::Themes)),
                    "{client:?} ranked the wrong row for {query}: {rows:?}"
                );
                assert_realistic_destinations(&rows, query, true);
            }
        }
    }

    #[test]
    fn realistic_sidebar_queries_put_actions_first_and_keep_destinations() {
        for client in [
            crate::ui_core::help_keys::HelpClient::Tui,
            crate::ui_core::help_keys::HelpClient::Gui,
        ] {
            for (query, expected) in [
                ("open sidebar", PaletteAction::OpenSidebar),
                ("close sidebar", PaletteAction::CloseSidebar),
                ("\"close, sidebar!\"", PaletteAction::CloseSidebar),
            ] {
                let rows = realistic_rows(client, query);
                assert_eq!(
                    rows.first().map(|row| &row.item.action),
                    Some(&expected),
                    "{client:?} ranked the wrong row for {query}: {rows:?}"
                );
                assert_realistic_destinations(&rows, query, false);
            }

            let rows = realistic_rows(client, "open/close sidebar");
            let open = rows
                .iter()
                .position(|row| row.item.action == PaletteAction::OpenSidebar)
                .expect("open action");
            let close = rows
                .iter()
                .position(|row| row.item.action == PaletteAction::CloseSidebar)
                .expect("close action");
            let surface = rows
                .iter()
                .position(|row| row.item.action == PaletteAction::OpenSurface(Surface::Sessions))
                .expect("sessions surface");
            assert!(open.max(close) < surface, "actions must lead: {rows:?}");
            assert_realistic_destinations(&rows, "open/close sidebar", false);
        }
    }

    #[test]
    fn realistic_aliases_plurals_channels_and_direct_names_work() {
        for client in [
            crate::ui_core::help_keys::HelpClient::Tui,
            crate::ui_core::help_keys::HelpClient::Gui,
        ] {
            assert_eq!(
                realistic_actions(client, "command"),
                realistic_actions(client, "commands"),
                "{client:?} split singular and plural commands"
            );
            for (query, expected) in [
                ("terminal voice", PaletteAction::RunSlash("/whisper")),
                ("gst", PaletteAction::OpenSession(1)),
                (
                    "trbl",
                    PaletteAction::OpenDocs("/getting-started/troubleshooting.html".to_string()),
                ),
                ("/whisper", PaletteAction::RunSlash("/whisper")),
                (
                    "/drop-release",
                    PaletteAction::RunSkill("/drop-release".to_string()),
                ),
                (
                    "/mutation-test-verify",
                    PaletteAction::RunSkill("/mutation-test-verify".to_string()),
                ),
            ] {
                assert_eq!(
                    realistic_actions(client, query).first(),
                    Some(&expected),
                    "{client:?} missed {query}"
                );
            }
            for channel in Channel::ALL {
                let rows = realistic_rows(client, channel.name());
                assert_eq!(
                    rows.first().map(|row| &row.item.action),
                    Some(&PaletteAction::SetupChannel(*channel)),
                    "{client:?} ranked {} wrong: {rows:?}",
                    channel.name()
                );
                assert!(
                    rows.iter().any(|row| {
                        row.item.action == PaletteAction::OpenDocs(channel.doc_path().to_string())
                    }),
                    "{client:?} missed {} docs: {rows:?}",
                    channel.name()
                );
            }
        }
    }

    #[test]
    fn realistic_genuine_miss_preserves_exact_ask_text() {
        let query = "  xyzzy \"quux\" /not-a-real-command?  ";
        for client in [
            crate::ui_core::help_keys::HelpClient::Tui,
            crate::ui_core::help_keys::HelpClient::Gui,
        ] {
            let rows = realistic_rows(client, query);
            assert_eq!(rows.len(), 1, "{client:?}: {rows:?}");
            assert_eq!(rows[0].item.kind, PaletteKind::Ask);
            assert_eq!(rows[0].item.title, query);
            assert_eq!(rows[0].item.action, PaletteAction::Ask(query.to_string()));
        }
    }

    /// The whole point of the keyword table: the user types the word for the
    /// job, not the name of the command (#2458).
    #[test]
    fn domain_words_find_the_command_that_does_the_job() {
        let items = vec![
            command("/whisper"),
            command("/evolve"),
            command("/mission-control"),
            command("/help"),
        ];
        let state = PaletteState::new(items);
        for (query, want) in [
            ("voice", "/whisper"),
            ("upgrade", "/evolve"),
            ("latest", "/evolve"),
            ("rsi", "/mission-control"),
            ("mc", "/mission-control"),
            ("commands", "/help"),
        ] {
            let mut state = PaletteState::new(state.items.clone());
            for c in query.chars() {
                state.type_char(c);
            }
            let top = state.visible().first().cloned().expect("a match");
            assert_eq!(
                top.item.action,
                PaletteAction::RunSlash(want),
                "{query} must find {want}"
            );
        }
    }

    /// A real name match beats a keyword match, even when the other row has
    /// the same exact word buried in its metadata.
    #[test]
    fn a_name_match_outranks_a_keyword_match() {
        let mut state = PaletteState::new(vec![
            command("/help"),
            command("/whisper").with_keywords("help"),
        ]);
        state.insert_text("help");
        assert_eq!(
            state.selected().map(|row| row.item.action),
            Some(PaletteAction::RunSlash("/help"))
        );
    }

    /// Prefixes and bounded abbreviations stay inside one candidate word.
    /// An explicit phrase alias may join words, but arbitrary letters cannot.
    #[test]
    fn prefixes_aliases_and_abbreviations_stay_bounded() {
        let target = item("git status", PaletteKind::Surface);
        assert!(score("stat", &target).is_some(), "stat finds status");
        assert!(score("gst", &target).is_some(), "gst is a declared alias");
        assert!(
            score("gts", &target).is_none(),
            "arbitrary letters cannot cross git and status"
        );
        assert!(score("zzz", &target).is_none());

        let troubleshooting = item("Troubleshooting", PaletteKind::Docs);
        assert!(score("trbl", &troubleshooting).is_some());
        assert!(score("tblr", &troubleshooting).is_none());

        let exact = item("theme", PaletteKind::Command);
        assert!(score("them", &exact).is_some(), "a prefix still works");
        assert!(
            score("the", &exact).is_none(),
            "a short non-vocabulary fragment is too weak"
        );
    }

    /// Conversational phrasing, plurals, aliases and command punctuation all
    /// reach the same real destination without changing Ask Crab's text.
    #[test]
    fn natural_theme_queries_reach_the_theme_surface() {
        for query in [
            "/theme",
            "theme",
            "themes",
            "appearance",
            "How do I change themes?",
            "change theme/appearance",
        ] {
            let mut state = PaletteState::new(surface_items());
            state.insert_text(query);
            let rows = state.visible();
            assert_eq!(
                rows.first().map(|row| &row.item.action),
                Some(&PaletteAction::OpenSurface(Surface::Themes)),
                "{query}"
            );
            assert!(
                rows.iter().all(|row| row.item.kind != PaletteKind::Ask),
                "a useful local answer is not a miss: {query}"
            );
        }
    }

    /// Skill prose is not a second keyword dump. It needs two query groups,
    /// stays inside twelve words, and cannot outrank a real skill title.
    #[test]
    fn skill_description_matching_is_bounded() {
        let related = PaletteItem::new(
            "/photos",
            "photo tools",
            PaletteKind::Skill,
            PaletteAction::RunSkill("/photos".to_string()),
        )
        .with_description("change theme with a saved workflow");
        assert!(score("change theme", &related).is_some());
        assert!(score("theme", &related).is_none());

        let unrelated = PaletteItem::new(
            "/photos",
            "photo tools",
            PaletteKind::Skill,
            PaletteAction::RunSkill("/photos".to_string()),
        )
        .with_description("change one two three four five six seven eight nine ten eleven theme");
        assert!(score("change theme", &unrelated).is_none());

        let titled = PaletteItem::new(
            "/theme",
            "photo tools",
            PaletteKind::Skill,
            PaletteAction::RunSkill("/theme".to_string()),
        )
        .with_description("change theme with a saved workflow");
        assert!(score("change theme", &titled).unwrap() > score("change theme", &related).unwrap());
    }

    /// Subtitles carry useful names directly, without scanning prose across
    /// the rest of the row.
    #[test]
    fn subtitles_are_searchable_fields() {
        let row = PaletteItem::new(
            "Unrelated",
            "keyboard bindings",
            PaletteKind::Docs,
            PaletteAction::OpenDocs("/features/themes.html".to_string()),
        );
        assert!(score("keyboard", &row).is_some());
        assert!(score("bindings", &row).is_some());
        assert!(score("missing", &row).is_none());
    }

    /// Short exact app words work, while arbitrary short fragments do not.
    #[test]
    fn short_app_vocabulary_is_explicit() {
        assert!(score("mc", &command("/mission-control")).is_some());
        assert!(score("ctx", &command("/usage")).is_some());
        assert!(score("zz", &item("zz", PaletteKind::Command)).is_none());
    }

    /// Order is a contract between the two frontends. Idle, the card is a
    /// menu of destinations: surfaces lead, then the action rows, then
    /// commands, conversations last, whatever the titles spell (#2491).
    /// Typed, score wins first and the kind only breaks ties.
    #[test]
    fn idle_orders_destinations_first_and_typed_orders_score_first() {
        let state = PaletteState::new(vec![
            item("zebra", PaletteKind::Session),
            item("alpha", PaletteKind::Surface),
            item("beta", PaletteKind::Command),
            item("gamma", PaletteKind::Surface),
        ]);
        let titles: Vec<String> = state
            .visible()
            .into_iter()
            .map(|row| row.item.title)
            .collect();
        assert_eq!(
            titles,
            vec!["alpha", "gamma", "beta", "zebra"],
            "an idle card leads with destinations, not a command dump"
        );

        // Typed: two rows with the same title and score are split by the
        // typed kind rank, an action before a conversation.
        let mut state = PaletteState::new(vec![
            item("alpha", PaletteKind::Session),
            item("alpha", PaletteKind::Command),
        ]);
        state.insert_text("alpha");
        let kinds: Vec<PaletteKind> = state
            .visible()
            .into_iter()
            .map(|row| row.item.kind)
            .collect();
        assert_eq!(kinds, vec![PaletteKind::Command, PaletteKind::Session]);
    }

    #[test]
    fn help_rows_are_typed_only_and_rank_between_actions_and_docs() {
        let mut state = PaletteState::new(vec![
            item("alpha", PaletteKind::Docs),
            item("alpha", PaletteKind::Help),
            item("alpha", PaletteKind::Action),
        ]);
        let idle: Vec<PaletteKind> = state
            .visible()
            .into_iter()
            .map(|row| row.item.kind)
            .collect();
        assert_eq!(idle, vec![PaletteKind::Action, PaletteKind::Docs]);

        state.insert_text("alpha");
        let typed: Vec<PaletteKind> = state
            .visible()
            .into_iter()
            .map(|row| row.item.kind)
            .collect();
        assert_eq!(
            typed,
            vec![PaletteKind::Action, PaletteKind::Help, PaletteKind::Docs]
        );
    }

    /// The idle suggestions hold for three seconds after the card opens,
    /// so the first paint is the field and the placeholder alone (#2491).
    #[test]
    fn the_idle_suggestions_wait_three_seconds_before_revealing() {
        let state = PaletteState::new(vec![item("alpha", PaletteKind::Surface)]);
        assert!(
            !state.idle_ready(Instant::now()),
            "a freshly opened card keeps its suggestions hidden"
        );
        assert!(
            state.idle_ready(Instant::now() + IDLE_REVEAL_DELAY + Duration::from_millis(1)),
            "three quiet seconds reveal the suggestions"
        );
    }

    /// The idle card trades the brain and compact commands for the surfaces
    /// that already carry them: usage and mission control lead instead
    /// (#2491).
    #[test]
    fn the_idle_card_swaps_brain_and_compact_for_their_surfaces() {
        let state = PaletteState::new(vec![
            command("/brain"),
            command("/compact"),
            command("/cd"),
            item("/usage", PaletteKind::Surface),
        ]);
        let titles: Vec<String> = state
            .visible()
            .into_iter()
            .map(|row| row.item.title)
            .collect();
        assert!(
            titles.contains(&"/usage".to_string()),
            "the usage surface stays on the idle card"
        );
        assert!(
            !titles.contains(&"/brain".to_string()),
            "brain is redundant with the usage surface"
        );
        assert!(
            !titles.contains(&"/compact".to_string()),
            "compact is redundant with mission control"
        );
        assert!(titles.contains(&"/cd".to_string()), "other commands stay");
    }

    /// The action rows sit between the surfaces and the commands on the idle
    /// card, so create topic and favorite are one glance away (#2491).
    #[test]
    fn the_idle_card_sits_action_rows_between_surfaces_and_commands() {
        let state = PaletteState::new(vec![
            item("/help", PaletteKind::Command),
            item("create topic", PaletteKind::NewTopic),
            item("Sessions", PaletteKind::Surface),
            item("favorite any session", PaletteKind::Favorite),
        ]);
        let titles: Vec<String> = state
            .visible()
            .into_iter()
            .map(|row| row.item.title)
            .collect();
        assert_eq!(
            titles,
            vec!["Sessions", "create topic", "favorite any session", "/help"]
        );
    }

    /// A kind chip narrows the card to that kind, pressing it again (None)
    /// gives the whole list back, and the cursor disarms either way so
    /// Enter acts on the narrowed list's best row (#2491).
    #[test]
    fn a_kind_chip_narrows_the_card_to_that_kind() {
        let mut state = PaletteState::new(vec![
            item("/help", PaletteKind::Command),
            item("Themes", PaletteKind::Surface),
            item("Seeker", PaletteKind::Docs),
        ]);
        state.arm(2);
        assert_eq!(state.cursor(), Some(2));

        state.set_kind_filter(Some(PaletteKind::Docs));
        let printed = state.visible();
        assert_eq!(printed.len(), 1, "the chip keeps only its own kind");
        assert_eq!(printed[0].item.kind, PaletteKind::Docs);
        assert_eq!(state.cursor(), None, "a chip press disarms the cursor");

        state.set_kind_filter(None);
        assert_eq!(state.visible().len(), 3, "releasing the chip restores all");
    }

    /// A miss while a chip is active shows an empty list, never the ask row:
    /// the chip owns what the query means, so offering a fresh session
    /// would answer a question nobody asked (#2491).
    #[test]
    fn the_ask_row_stays_quiet_while_a_chip_filters() {
        let mut state = PaletteState::new(vec![item("/help", PaletteKind::Command)]);
        state.set_kind_filter(Some(PaletteKind::Docs));
        for c in "zzz".chars() {
            state.type_char(c);
        }
        assert!(
            state.visible().is_empty(),
            "a filtered miss stays empty, no ask row"
        );
    }

    /// The cursor starts unarmed so Enter acts on the best match, and the
    /// first arrow press steps into the list. Up from nothing lands on the
    /// last row, the way a menu wraps at the ends.
    #[test]
    fn the_first_arrow_arms_the_list_and_the_cursor_clamps() {
        let mut state = PaletteState::new(vec![
            item("one", PaletteKind::Command),
            item("two", PaletteKind::Command),
        ]);
        assert_eq!(state.cursor(), None);
        state.move_by(-1, 10);
        assert_eq!(state.cursor(), Some(1), "up from nothing lands on the last");
        state.move_by(1, 10);
        assert_eq!(state.cursor(), Some(1), "the cursor stops at the last row");
        state.move_by(-5, 10);
        assert_eq!(state.cursor(), Some(0), "and at the first");

        // A new query re-arms the best row rather than keeping a stale index.
        state.type_char('t');
        assert_eq!(state.cursor(), None);
    }

    /// Scrolling keeps the armed row on screen, so the printed window is the
    /// one the user is stepping through.
    #[test]
    fn scrolling_follows_the_armed_row() {
        let mut state = PaletteState::new(
            (0..10)
                .map(|ix| item(&format!("row{ix}"), PaletteKind::Command))
                .collect(),
        );
        for _ in 0..7 {
            state.move_by(1, 3);
        }
        assert_eq!(state.cursor(), Some(6));
        assert_eq!(state.scroll(), 4, "rows 4..7 are the visible window");
    }

    /// Nothing matched: the ask row carries the query and the roast is its
    /// subtitle. The line is stable for a query, so it does not flicker as
    /// the user types, and it never names the user.
    #[test]
    fn no_match_keeps_a_stable_short_line() {
        let mut state = PaletteState::new(vec![command("/help")]);
        for c in "qwx".chars() {
            state.type_char(c);
        }
        let rows = state.visible();
        assert_eq!(rows.len(), 1, "the miss offers exactly the ask row");
        assert_eq!(
            state.selected().map(|row| row.item.kind),
            Some(PaletteKind::Ask)
        );
        assert_eq!(rows[0].item.subtitle, roast("qwx"));

        let line = roast("qwx");
        assert_eq!(line, roast("qwx"), "the same query gets the same line");
        assert_eq!(line, roast("QWX"), "case does not change it");
        assert!(line.chars().count() < 80, "the line must fit one row");
        assert!(line.is_ascii(), "the card prints plain punctuation only");
    }

    /// A query nothing matches offers a fresh session carrying it: exactly one
    /// row, the typed text on it, Enter sends it (#2482).
    #[test]
    fn seeker_no_match_offers_a_new_session_carrying_the_query() {
        let mut state = PaletteState::new(vec![command("/whisper")]);
        let query = "  I want to set up a browser automation?  ";
        for c in query.chars() {
            state.type_char(c);
        }
        let rows = state.visible();
        assert_eq!(rows.len(), 1, "a miss must offer exactly the ask row");
        assert_eq!(rows[0].item.kind, PaletteKind::Ask);
        assert_eq!(rows[0].item.title, query);
        assert_eq!(rows[0].item.action, PaletteAction::Ask(query.to_string()));
    }

    /// A useful local answer suppresses Ask Crab instead of adding noise.
    #[test]
    fn seeker_local_match_does_not_offer_ask() {
        let mut state = PaletteState::new(vec![command("/whisper")]);
        state.insert_text("  whisper  ");
        let rows = state.visible();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].item.kind, PaletteKind::Command);
        assert_eq!(rows[0].item.action, PaletteAction::RunSlash("/whisper"));
    }

    /// #2721: a session whose title never names the query still surfaces when
    /// its messages do. The deep search hands the row the matching snippet as
    /// its subtitle and the query as a keyword, so the engine ranks it in.
    #[test]
    fn seeker_content_only_session_surfaces_with_a_snippet() {
        let snippet = "we shipped the kubernetes rollout today";
        let mut state = PaletteState::new(vec![
            PaletteItem::new(
                "Deploy notes",
                snippet,
                PaletteKind::Session,
                PaletteAction::OpenSession(42),
            )
            .with_keywords("kubernetes"),
        ]);
        state.insert_text("kubernetes");
        let rows = state.visible();
        let row = rows
            .iter()
            .find(|r| r.item.action == PaletteAction::OpenSession(42))
            .expect("the content-only session surfaces");
        assert_eq!(row.item.subtitle, snippet, "the snippet stands in");
    }

    /// #2721: a title match keeps its date subtitle and still ranks in. Deep
    /// search adds content hits without changing how a named session is found.
    #[test]
    fn seeker_title_match_is_unchanged_by_deep_search() {
        let mut state = PaletteState::new(vec![PaletteItem::new(
            "kubernetes deploy",
            "2026-11-05 12:00",
            PaletteKind::Session,
            PaletteAction::OpenSession(7),
        )]);
        state.insert_text("kubernetes");
        let rows = state.visible();
        let row = rows
            .iter()
            .find(|r| r.item.action == PaletteAction::OpenSession(7))
            .expect("the title match surfaces");
        assert_eq!(row.item.subtitle, "2026-11-05 12:00", "the date stays");
    }

    /// #2721: swapping the catalog keeps the query and caret, and re-clamps the
    /// armed row so it never points past the shorter list.
    #[test]
    fn seeker_refresh_items_keeps_query_and_clamps_cursor() {
        let mut state = PaletteState::new(vec![
            item("alpha one", PaletteKind::Command),
            item("alpha two", PaletteKind::Command),
            item("alpha three", PaletteKind::Command),
        ]);
        state.insert_text("alpha");
        state.arm(2);
        assert_eq!(state.cursor, Some(2));
        state.refresh_items(vec![item("alpha one", PaletteKind::Command)]);
        assert_eq!(state.query(), "alpha", "the query survives");
        assert_eq!(state.caret(), 5, "the caret survives");
        assert_eq!(state.cursor, Some(0), "the cursor clamps to the list");
    }

    /// #2721: the card opens with title rows only, then the debounced content
    /// read lands and refresh_items rebuilds the catalog. The late hit now
    /// surfaces with its snippet while the typed query is left untouched.
    #[test]
    fn seeker_refresh_items_surfaces_a_late_content_hit() {
        let mut state = PaletteState::new(vec![PaletteItem::new(
            "Deploy notes",
            "2026-11-05 12:00",
            PaletteKind::Session,
            PaletteAction::OpenSession(42),
        )]);
        state.insert_text("kubernetes");
        assert!(
            state
                .visible()
                .iter()
                .all(|r| r.item.action != PaletteAction::OpenSession(42)),
            "no title match before the content read"
        );
        let snippet = "we shipped the kubernetes rollout today";
        state.refresh_items(vec![
            PaletteItem::new(
                "Deploy notes",
                snippet,
                PaletteKind::Session,
                PaletteAction::OpenSession(42),
            )
            .with_keywords("kubernetes"),
        ]);
        let rows = state.visible();
        let row = rows
            .iter()
            .find(|r| r.item.action == PaletteAction::OpenSession(42))
            .expect("the late content hit surfaces");
        assert_eq!(row.item.subtitle, snippet);
        assert_eq!(state.query(), "kubernetes", "the query is untouched");
    }

    /// The favorite row answers to the words a user types (#2487).
    #[test]
    fn seeker_favorite_row_answers_to_the_words() {
        let row = action(PaletteAction::Favorite);
        assert_eq!(row.kind, PaletteKind::Favorite);
        assert_eq!(row.action, PaletteAction::Favorite);
        let mut state = PaletteState::new(vec![
            command("/new"),
            row,
            item("topics we made", PaletteKind::Session),
        ]);
        for c in "favorite".chars() {
            state.type_char(c);
        }
        assert_eq!(
            state.selected().map(|r| r.item.kind),
            Some(PaletteKind::Favorite),
            "the row prints on top"
        );
    }

    /// Picking the favorite row arms the same session picker, and the pick
    /// carries the pin toggle instead of opening the chat (#2487).
    #[test]
    fn seeker_favorite_pick_toggles_the_picked_session() {
        let sessions = vec![PaletteItem::new(
            "invoices",
            "2026-11-02 21:00",
            PaletteKind::Session,
            PaletteAction::OpenSession(2),
        )];
        let mut state = PaletteState::picking(PickFor::Favorite, sessions);
        for c in "invo".chars() {
            state.type_char(c);
        }
        assert_eq!(
            state.selected().map(|r| r.item.action),
            Some(PaletteAction::FavoriteToggle(2)),
            "the pick pins the session, it does not open the chat"
        );
    }

    /// The create-topic row answers to the words a user types, over anything
    /// else naming a session (#2482).
    #[test]
    fn seeker_create_topic_row_answers_to_the_words() {
        let row = action(PaletteAction::NewTopic);
        assert_eq!(row.kind, PaletteKind::NewTopic);
        assert_eq!(row.action, PaletteAction::NewTopic);
        let mut state = PaletteState::new(vec![
            command("/new"),
            row,
            item("topics we made", PaletteKind::Session),
        ]);
        for c in "create topic".chars() {
            state.type_char(c);
        }
        assert_eq!(
            state.selected().map(|r| r.item.kind),
            Some(PaletteKind::NewTopic),
            "the row prints on top"
        );
    }

    /// The pick prints one sentence naming its job, and no two purposes share
    /// it: a card that says the same thing for every pick names nothing
    /// (#2711).
    #[test]
    fn every_pick_prints_its_own_sentence() {
        let purposes = [PickFor::NewTopic, PickFor::Favorite, PickFor::GroupTopics];
        let sentences: Vec<&str> = purposes.iter().map(|it| pick_prompt(*it)).collect();
        for (purpose, sentence) in purposes.iter().zip(&sentences) {
            assert!(!sentence.is_empty(), "{purpose:?} prints a sentence");
            assert_eq!(
                *sentence,
                pick_prompt(*purpose),
                "{purpose:?} says the same thing twice"
            );
        }
        assert_eq!(
            sentences[0], "pick the session that gets the new topic",
            "the topic pick names the session that receives the topic"
        );
        assert_eq!(
            sentences[1], "pick the session to pin to the top",
            "the favorite pick names the pin"
        );
        assert_eq!(
            sentences[2], "pick the session that holds the topics",
            "the group pick names the holder"
        );
    }

    /// Picking the group row arms the same picker and the pick names the
    /// conversation that holds the topics, instead of opening it (#2713).
    #[test]
    fn seeker_group_pick_names_the_holder() {
        let sessions = vec![PaletteItem::new(
            "crabsland ops",
            "2026-11-03 08:00",
            PaletteKind::Session,
            PaletteAction::OpenSession(7),
        )];
        let mut state = PaletteState::picking(PickFor::GroupTopics, sessions);
        assert_eq!(
            state.visible().len(),
            1,
            "an empty field prints every conversation"
        );
        for c in "crabs".chars() {
            state.type_char(c);
        }
        assert_eq!(
            state.selected().map(|r| r.item.action),
            Some(PaletteAction::GroupTopicsOn(7)),
            "the pick names the holder, it does not open the chat"
        );
    }

    /// Every purpose maps a session row to its own action: a new variant
    /// cannot fall through to opening the chat (#2711).
    #[test]
    fn every_pick_purpose_maps_to_its_own_action() {
        let row = || {
            vec![PaletteItem::new(
                "invoices",
                "2026-11-02 21:00",
                PaletteKind::Session,
                PaletteAction::OpenSession(2),
            )]
        };
        for (purpose, expected) in [
            (PickFor::NewTopic, PaletteAction::NewTopicOn(2)),
            (PickFor::Favorite, PaletteAction::FavoriteToggle(2)),
            (PickFor::GroupTopics, PaletteAction::GroupTopicsOn(2)),
        ] {
            let mut state = PaletteState::picking(purpose, row());
            for c in "invo".chars() {
                state.type_char(c);
            }
            assert_eq!(
                state.selected().map(|r| r.item.action),
                Some(expected),
                "{purpose:?} must carry its own action"
            );
        }
    }

    /// Picking the row re-arms the card as a picker: empty field, every
    /// conversation, typing narrows, and a pick names the session for the
    /// topic dialog instead of opening the chat. A miss in the picker stays
    /// silent; it must not offer a fresh session mid-pick (#2482).
    #[test]
    fn seeker_create_topic_pick_names_the_session_for_the_dialog() {
        let sessions = vec![
            PaletteItem::new(
                "crabsland ops",
                "2026-11-03 08:00",
                PaletteKind::Session,
                PaletteAction::OpenSession(1),
            ),
            PaletteItem::new(
                "invoices",
                "2026-11-02 21:00",
                PaletteKind::Session,
                PaletteAction::OpenSession(2),
            ),
        ];
        let mut state = PaletteState::picking(PickFor::NewTopic, sessions);
        assert_eq!(
            state.visible().len(),
            2,
            "an empty field prints every conversation"
        );
        for c in "invo".chars() {
            state.type_char(c);
        }
        assert_eq!(
            state.selected().map(|r| r.item.action),
            Some(PaletteAction::NewTopicOn(2)),
            "the pick names the session, it does not open the chat"
        );
        for c in "zzz".chars() {
            state.type_char(c);
        }
        assert!(
            state.visible().is_empty(),
            "a miss in the picker stays silent"
        );
    }

    /// Latin diacritics fold on both sides without slicing a character or
    /// reviving weak mid-word matching.
    #[test]
    fn multi_byte_titles_are_safe() {
        let target = item("Configuração do projeto", PaletteKind::Session);
        assert!(score("config", &target).is_some());
        assert!(score("configuracao", &target).is_some());
        assert!(score("ção", &target).is_none());
        assert!(score("zzz", &target).is_none());
    }

    /// A session is named by its title and nothing else, so a word that sits
    /// inside that name still has to find it (#2674).
    #[test]
    fn session_title_matches_a_word_inside_it() {
        let session = PaletteItem::new(
            "OCProxy",
            "2026-11-07 01:28",
            PaletteKind::Session,
            PaletteAction::OpenSession(9),
        );
        assert!(
            score("proxy", &session).is_some(),
            "lowercase proxy must find the OCProxy session"
        );
        assert!(
            score("PROXY", &session).is_some(),
            "uppercase PROXY must find it too"
        );
        assert!(score("ocproxy", &session).is_some(), "exact title");
        assert!(
            score("ocpr", &session).is_some(),
            "a four-letter prefix still matches"
        );
        assert!(
            score("ocp", &session).is_none(),
            "three characters stay below the prefix floor"
        );
        assert!(score("ox", &session).is_none(), "two letters stay noise");
        assert!(
            score("roxy", &session).is_some(),
            "a four-letter word inside the title matches"
        );
    }

    /// The mid-word title tier is a guess, so a field that actually says the
    /// word still wins (#2674).
    #[test]
    fn a_whole_word_hit_outranks_a_mid_word_title() {
        let mid_word = PaletteItem::new(
            "OCProxy",
            "2026-11-07 01:28",
            PaletteKind::Session,
            PaletteAction::OpenSession(9),
        );
        let keyword = PaletteItem::new(
            "Session nine",
            "2026-11-07 01:28",
            PaletteKind::Session,
            PaletteAction::OpenSession(10),
        )
        .with_keywords("proxy");
        let mid = score("proxy", &mid_word).expect("mid-word title match");
        let word = score("proxy", &keyword).expect("keyword match");
        assert!(
            word > mid,
            "keyword {word} must outrank mid-word title {mid}"
        );
    }

    /// Only a session leans on its title for its name. A command keeps
    /// whole-word title matching, so a mid-word guess cannot surface it.
    #[test]
    fn a_command_title_keeps_whole_word_matching() {
        let command = PaletteItem::new(
            "OCProxy",
            "saved shortcut",
            PaletteKind::Command,
            PaletteAction::RunSlash("/proxy"),
        );
        assert!(
            score("proxy", &command).is_none(),
            "a command title does not match a word inside it"
        );
        assert!(
            score("ocproxy", &command).is_some(),
            "the whole title still matches"
        );
    }

    /// The idle card opens on the curated menu: destinations lead, the two
    /// redundant command rows are gone (their screens carry them), chats and
    /// docs trail, and the print stays bounded by the one catalogue cap
    /// (#2491).
    #[test]
    fn an_empty_query_lists_the_curated_idle_menu() {
        let mut items: Vec<PaletteItem> = Vec::new();
        for name in ["/brain", "/compact", "/help", "/evolve"] {
            items.push(command(name));
        }
        items.push(item("usage", PaletteKind::Surface));
        items.push(item("sessions", PaletteKind::Surface));
        items.push(item("docs page", PaletteKind::Docs));
        items.push(item("chat one", PaletteKind::Session));
        let state = PaletteState::new(items);
        let titles: Vec<String> = state
            .visible()
            .into_iter()
            .map(|row| row.item.title)
            .collect();
        // Eight rows went in; brain and compact do not print on idle.
        assert_eq!(titles.len(), 6, "brain and compact are dropped on idle");
        assert!(!titles.contains(&"/brain".to_string()));
        assert!(!titles.contains(&"/compact".to_string()));
        // Destinations lead; the surface tie breaks by title.
        assert_eq!(titles[0], "sessions");
        assert_eq!(titles[1], "usage");
        // Then commands, docs, chats, in idle_rank order.
        assert_eq!(titles[2], "/evolve");
        assert_eq!(titles[3], "/help");
        assert_eq!(titles[4], "docs page");
        assert_eq!(titles[5], "chat one");
        assert_eq!(
            state.selected().map(|row| row.item.title.clone()),
            Some("sessions".to_string()),
            "Enter with nothing typed acts on the first destination"
        );
    }

    /// One chord table for both clients: alt+space everywhere, cmd-k in the
    /// window, and nothing else opens the card.
    #[test]
    fn only_the_two_named_chords_open_the_card() {
        assert!(opens(true, false, " "));
        assert!(opens(true, false, "space"));
        assert!(opens(false, true, "k"));
        assert!(!opens(false, false, " "));
        assert!(!opens(true, false, "k"));
        assert!(!opens(true, false, "f"));
        assert!(!opens(false, true, " "));
    }

    /// #2894: the hint printed on screen names the default chord on every
    /// platform. The platform alias still opens the card, but a footer teaches
    /// the default, and this one now agrees with Help and the other footers.
    #[test]
    fn the_printed_chord_is_the_default_one() {
        assert_eq!(seeker_chord_label(), "alt+space");
        assert!(
            opens(true, false, "space"),
            "the printed chord must be one the handler answers"
        );
    }

    /// The terminal gets the bare chord: crossterm reports the ESC prefix of
    /// alt+space as the ALT modifier on the space event, so the gate sees the
    /// chord intact (#2491).
    #[test]
    fn the_terminal_chord_is_alt_space() {
        assert!(opens_in_terminal(true, " "));
        assert!(opens_in_terminal(true, "space"));
        assert!(!opens_in_terminal(false, " "));
        assert!(!opens_in_terminal(true, "f"));
    }

    /// Every destination prints the bare command that opens it, so no row
    /// carries a screen name the user never typed (#2491).
    #[test]
    fn every_surface_names_the_command_that_opens_it() {
        let items = surface_items();
        assert_eq!(items.len(), SURFACES.len());
        for surface in SURFACES {
            let command = surface.command().expect("every surface names a command");
            assert!(command.starts_with('/'), "{command}");
            assert_eq!(surface.title(), command);
        }
        for item in items {
            assert_eq!(item.kind, PaletteKind::Surface);
            assert!(item.title.starts_with('/'), "{}", item.title);
        }
    }

    /// A click arms the row it landed on, and Enter then runs that row. The
    /// window sends every click through this path so a click and a key press
    /// can never act on different rows (#2458).
    #[test]
    fn a_click_arms_the_row_it_landed_on() {
        let mut state = PaletteState::new((0..5).map(|_| command("/cmd")).collect());
        state.arm(3);
        assert_eq!(state.cursor(), Some(3));
        assert_eq!(
            state.selected().map(|row| row.item.title),
            Some("/cmd".to_string())
        );

        // A click below the last printed row still arms something real.
        state.arm(99);
        assert_eq!(state.cursor(), Some(state.visible().len() - 1));

        // Typing disarms, so Enter goes back to the best match.
        state.type_char('c');
        assert_eq!(state.cursor(), None);
    }

    /// The space is part of a phrase, not a hotkey: "mission control" has to
    /// find /mission-control, and typing it must not split the query.
    #[test]
    fn spaces_in_a_query_are_ignored_for_matching() {
        let mut state = PaletteState::new(vec![command("/mission-control")]);
        for c in "mission control".chars() {
            state.type_char(c);
        }
        assert_eq!(state.query(), "mission control");
        assert_eq!(
            state.selected().map(|row| row.item.action),
            Some(PaletteAction::RunSlash("/mission-control"))
        );
    }

    /// Every channel gets a row that starts its setup, titled with the name the
    /// user types, so the row and the docs page answer to the same word (#2462).
    #[test]
    fn every_channel_gets_one_setup_row() {
        let rows = channel_items();
        assert_eq!(rows.len(), Channel::ALL.len());
        for (row, channel) in rows.iter().zip(Channel::ALL) {
            assert_eq!(row.kind, PaletteKind::Channel);
            assert_eq!(row.title, channel.name());
            assert_eq!(row.action, PaletteAction::SetupChannel(*channel));
            assert!(
                row.subtitle.contains("set up") || row.subtitle.contains("scan"),
                "{} needs its steps, got {:?}",
                channel.name(),
                row.subtitle
            );
        }
    }

    /// The whole point: type the channel and the setup row is the first thing
    /// Enter acts on, above the docs page that shares its name.
    #[test]
    fn typing_a_channel_arms_its_setup_row() {
        let mut items = channel_items();
        items.extend(crate::ui_core::docs::items());
        let mut state = PaletteState::new(items);
        for c in "telegram".chars() {
            state.type_char(c);
        }
        assert_eq!(
            state.selected().map(|row| row.item.action),
            Some(PaletteAction::SetupChannel(Channel::Telegram))
        );
    }

    /// The window's `/whisper` row is clipboard dictation, so the words that
    /// name the microphone must not arm it: the composer has its own control
    /// and its own row (#3044). The terminal keeps every word, because there
    /// `/whisper` is the only way to talk.
    #[test]
    fn the_window_keeps_the_microphone_words_off_the_clipboard_command() {
        let window = window_keywords_for("/whisper");
        for word in ["mic", "microphone", "dictate", "dictation", "record"] {
            assert!(
                !window.split_whitespace().any(|token| token == word),
                "{word} names the composer's microphone, not the clipboard flow"
            );
        }
        assert!(window.contains("clipboard"));
        for command in ["/evolve", "/models"] {
            assert_eq!(
                window_keywords_for(command),
                keywords_for(command),
                "{command} keeps the table's own words"
            );
        }
    }

    /// The phrases a person actually types on the way to a page, a command or
    /// a channel (#2461). A multi-word query used to be flattened into one
    /// subsequence, so "terminal voice" had to appear letter for letter inside
    /// a single field and matched nothing at all.
    #[test]
    fn a_phrase_arms_the_row_that_answers_it() {
        fn all_items() -> Vec<PaletteItem> {
            let mut items: Vec<PaletteItem> = crate::ui_core::commands::SLASH_COMMANDS
                .iter()
                .map(|cmd| {
                    PaletteItem::new(
                        cmd.name,
                        cmd.description,
                        PaletteKind::Command,
                        PaletteAction::RunSlash(cmd.name),
                    )
                    .with_keywords(keywords_for(cmd.name))
                })
                .collect();
            items.extend(surface_items());
            items.extend(crate::ui_core::docs::items());
            items.extend(channel_items());
            items
        }

        fn armed(query: &str) -> Option<PaletteAction> {
            let mut state = PaletteState::new(all_items());
            for c in query.chars() {
                state.type_char(c);
            }
            state.selected().map(|row| row.item.action)
        }

        fn titles(query: &str) -> Vec<String> {
            let mut state = PaletteState::new(all_items());
            for c in query.chars() {
                state.type_char(c);
            }
            state
                .visible()
                .into_iter()
                .map(|row| row.item.title)
                .collect()
        }

        assert_eq!(
            armed("terminal voice"),
            Some(PaletteAction::RunSlash("/whisper")),
            "the phrase that names the microphone has to arm it"
        );
        assert_eq!(
            armed("upgrade"),
            Some(PaletteAction::RunSlash("/evolve")),
            "an answer about upgrading is the updater's row"
        );
        assert_eq!(
            armed("daemon troubleshooting"),
            Some(PaletteAction::OpenDocs("/getting-started/troubleshooting.html".to_string())),
            "a daemon problem is a troubleshooting page"
        );
        assert_eq!(
            armed("automation every morning"),
            Some(PaletteAction::OpenDocs("/features/cron-jobs.html".to_string())),
            "a daily automation is the cron page"
        );
        let trello = titles("trello");
        assert!(
            trello.contains(&"Trello".to_string()),
            "the setup row has to be reachable: {trello:?}"
        );
    }

    /// The owner's command queries, as tests (#2482): the words a person
    /// types without knowing a command's name still have to arm exactly one
    /// row, and every channel name has to reach its setup row and its docs
    /// page at once, because "how do I connect telegram" is both a question
    /// about the channel and about the docs that explain it.
    #[test]
    fn seeker_phrase_reaches_the_commands_the_owner_named() {
        fn all_items() -> Vec<PaletteItem> {
            let mut items: Vec<PaletteItem> = crate::ui_core::commands::SLASH_COMMANDS
                .iter()
                .map(|cmd| {
                    PaletteItem::new(
                        cmd.name,
                        cmd.description,
                        PaletteKind::Command,
                        PaletteAction::RunSlash(cmd.name),
                    )
                    .with_keywords(keywords_for(cmd.name))
                })
                .collect();
            items.extend(surface_items());
            items.extend(crate::ui_core::docs::items());
            items.extend(channel_items());
            items
        }

        fn state_for(query: &str) -> PaletteState {
            let mut state = PaletteState::new(all_items());
            for c in query.chars() {
                state.type_char(c);
            }
            state
        }

        fn armed(query: &str) -> Option<PaletteAction> {
            state_for(query).selected().map(|row| row.item.action)
        }

        fn actions(query: &str) -> Vec<PaletteAction> {
            state_for(query)
                .visible()
                .into_iter()
                .map(|row| row.item.action)
                .collect()
        }

        assert_eq!(
            armed("local voice"),
            Some(PaletteAction::RunSlash("/whisper")),
            "the other way of naming the microphone lands on the same row"
        );
        assert_eq!(
            armed("update"),
            Some(PaletteAction::RunSlash("/evolve")),
            "update and upgrade are one intent: the updater"
        );
        for (name, channel) in [
            ("telegram", Channel::Telegram),
            ("discord", Channel::Discord),
            ("slack", Channel::Slack),
            ("whatsapp", Channel::WhatsApp),
        ] {
            let found = actions(name);
            assert!(
                found.contains(&PaletteAction::SetupChannel(channel)),
                "{name} has to reach its setup row: {found:?}"
            );
            assert!(
                found.contains(&PaletteAction::OpenDocs(channel.doc_path().to_string())),
                "{name} has to reach its docs page next to the setup row: {found:?}"
            );
        }
    }

    /// Every docs row opens the official site, page level (#2482): the Seeker
    /// carries the 32 pages and links out, so the assertion is the URL, not a
    /// local file. The daemon query is the one from the bug report screenshot,
    /// where the site's own search matched a section and the Seeker did not.
    #[test]
    fn seeker_docs_open_the_official_pages() {
        fn armed(query: &str) -> Option<PaletteAction> {
            let mut items: Vec<PaletteItem> = crate::ui_core::commands::SLASH_COMMANDS
                .iter()
                .map(|cmd| {
                    PaletteItem::new(
                        cmd.name,
                        cmd.description,
                        PaletteKind::Command,
                        PaletteAction::RunSlash(cmd.name),
                    )
                    .with_keywords(keywords_for(cmd.name))
                })
                .collect();
            items.extend(surface_items());
            items.extend(crate::ui_core::docs::items());
            items.extend(channel_items());
            let mut state = PaletteState::new(items);
            for c in query.chars() {
                state.type_char(c);
            }
            state.selected().map(|row| row.item.action)
        }

        assert_eq!(
            armed("daemon trouble"),
            Some(PaletteAction::OpenDocs("/getting-started/troubleshooting.html".to_string())),
            "the short form from the report has to land on troubleshooting"
        );
        assert_eq!(
            armed("automation"),
            Some(PaletteAction::OpenDocs("/features/cron-jobs.html".to_string())),
            "the single word automation is the cron page"
        );
        assert_eq!(
            armed("browser automation"),
            Some(PaletteAction::OpenDocs("/features/browser.html".to_string())),
            "naming the browser makes the more specific page win"
        );
        let official = |path: &str| format!("{}{}", crate::ui_core::docs::DOCS_BASE, path);
        for path in [
            "/getting-started/troubleshooting.html",
            "/features/cron-jobs.html",
            "/channels/telegram.html",
            "/channels/discord.html",
            "/channels/slack.html",
            "/channels/whatsapp.html",
        ] {
            assert_eq!(
                crate::ui_core::docs::url(path),
                official(path),
                "docs rows open the official site: {path}"
            );
        }
        for page in crate::ui_core::docs::pages() {
            assert_eq!(
                crate::ui_core::docs::url(page.path),
                official(page.path),
                "every carried page is an official URL: {}",
                page.title
            );
        }
    }

    /// The hint is for a channel that is not live: once it is configured the
    /// card goes quiet instead of nagging about work already done.
    #[test]
    fn the_hint_only_speaks_for_an_unconfigured_channel() {
        assert_eq!(
            channel_hint("telegram", &[]),
            Some(Channel::Telegram.setup_hint())
        );
        assert_eq!(
            channel_hint("how do i setup telegram bot", &[]),
            Some(Channel::Telegram.setup_hint())
        );
        assert_eq!(channel_hint("telegram", &[Channel::Telegram]), None);
        assert_eq!(channel_hint("sessions", &[]), None);
        assert_eq!(channel_hint("", &[]), None);
    }

    /// A short stem still names the channel, because people type `tele`; a
    /// word that merely contains part of a channel name does not fire, and
    /// neither does a two letter prefix.
    #[test]
    fn a_channel_is_matched_on_its_name_not_on_a_fragment() {
        assert_eq!(Channel::named_in("te"), None);
        assert_eq!(Channel::named_in("tele"), Some(Channel::Telegram));
        assert_eq!(Channel::named_in("telegraph"), None);
        assert_eq!(Channel::named_in("telegram"), Some(Channel::Telegram));
        assert_eq!(Channel::named_in("WHATSAPP"), Some(Channel::WhatsApp));
    }

    /// The caret blinks while typing and hides once the field is idle, which
    /// is the Spotlight behaviour the owner asked for (#2531).
    #[test]
    fn seeker_caret_blinks_then_hides_when_typing_stops() {
        let start = Instant::now();
        assert!(
            caret_blinks(start, start, CARET_IDLE_AFTER),
            "a fresh key shows it"
        );
        assert!(caret_blinks(
            start,
            start + CARET_IDLE_AFTER / 2,
            CARET_IDLE_AFTER
        ));
        assert!(
            !caret_blinks(start, start + CARET_IDLE_AFTER, CARET_IDLE_AFTER),
            "at the window's edge the field is idle and the caret is gone"
        );
        assert!(!caret_blinks(
            start,
            start + CARET_IDLE_AFTER * 10,
            CARET_IDLE_AFTER
        ));
    }

    /// A clock that reads earlier than the last key must not panic and must
    /// not resurrect the caret: `saturating_duration_since` yields zero, so
    /// the field counts as freshly typed and the caret shows.
    #[test]
    fn seeker_caret_survives_a_backwards_clock() {
        let now = Instant::now();
        assert!(caret_blinks(
            now,
            now - Duration::from_millis(5),
            CARET_IDLE_AFTER
        ));
    }

    fn caret_inserts_at_the_caret(state: &mut PaletteState) {
        state.insert_text("ac");
        state.move_caret(-1);
        state.type_char('b');
        assert_eq!(state.query(), "abc");
        assert_eq!(state.caret(), 2);

        state.insert_text("é");
        assert_eq!(state.query(), "abéc");
        assert_eq!(state.caret(), 3);
        state.move_caret(1);
        state.type_char('🦀');
        assert_eq!(state.query(), "abéc🦀");
        assert_eq!(state.caret(), 5);

        state.move_caret(-99);
        state.type_char('\n');
        assert_eq!(state.query(), "abéc🦀", "control input stays out");
    }

    #[test]
    fn palette_caret_inserts_at_the_caret() {
        caret_inserts_at_the_caret(&mut PaletteState::new(Vec::new()));
    }

    #[test]
    fn palette_caret_movement_clamps_and_collapses_selection() {
        let mut state = PaletteState::new(Vec::new());
        state.insert_text("a🦀b");
        assert_eq!(state.caret(), 3);
        state.move_caret(-1);
        assert_eq!(state.caret(), 2);
        state.move_caret(-99);
        assert_eq!(state.caret(), 0);
        state.move_caret(99);
        assert_eq!(state.caret(), 3);

        state.select_to(1);
        assert_eq!(state.selection(), Some((1, 3)));
        state.move_caret(-1);
        assert_eq!(state.caret(), 1, "left collapses to the selection start");
        assert_eq!(state.selection(), None);

        state.select_all();
        assert_eq!(state.selection(), Some((0, 3)));
        state.move_caret(1);
        assert_eq!(state.caret(), 3, "right collapses to the selection end");
        assert_eq!(state.selection(), None);
    }

    #[test]
    fn palette_caret_word_movement_matches_the_composer() {
        let mut state = PaletteState::new(Vec::new());
        state.insert_text("alpha beta gamma");
        state.move_caret_word(-1);
        assert_eq!(state.caret(), 11);
        state.move_caret_word(-1);
        assert_eq!(state.caret(), 6);
        state.move_caret_word(-1);
        assert_eq!(state.caret(), 0);
        state.move_caret_word(1);
        assert_eq!(state.caret(), 6);
        state.move_caret_word(1);
        assert_eq!(state.caret(), 11);
        state.move_caret_word(1);
        assert_eq!(state.caret(), 16);

        state.clear();
        state.insert_text("olá mundo");
        state.move_caret(-99);
        state.move_caret_word(1);
        assert_eq!(state.caret(), 4, "multibyte words still count in chars");
    }

    #[test]
    fn palette_caret_selection_peek_and_render_spans() {
        let mut state = PaletteState::new(Vec::new());
        state.insert_text("alpha beta");
        state.move_caret(-99);
        state.select_to(5);
        assert_eq!(state.selection(), Some((0, 5)));
        assert_eq!(state.selected_text(), Some("alpha"));
        assert_eq!(state.render_spans(), ("", "alpha", " beta"));

        state.collapse();
        assert_eq!(state.render_spans(), ("alpha", "", " beta"));
        state.move_caret(1);
        assert_eq!(state.render_spans(), ("alpha ", "", "beta"));
        state.select_all();
        assert_eq!(state.render_spans(), ("", "alpha beta", ""));
    }

    #[test]
    fn palette_caret_insert_replaces_and_take_cuts_selection() {
        let mut state = PaletteState::new(Vec::new());
        state.insert_text("alpha beta");
        state.select_all();
        state.insert_text("x");
        assert_eq!(state.query(), "x");
        assert_eq!(state.caret(), 1);
        assert_eq!(state.selection(), None);

        state.clear();
        state.insert_text("alpha beta");
        state.move_caret(-99);
        state.select_to(5);
        assert_eq!(state.take_selected_text().as_deref(), Some("alpha"));
        assert_eq!(state.query(), " beta");
        assert_eq!(state.caret(), 0);
        assert_eq!(state.selection(), None);
        assert_eq!(state.take_selected_text(), None);
    }

    #[test]
    fn palette_caret_delete_backward_forward_and_selection() {
        let mut state = PaletteState::new(Vec::new());
        state.insert_text("aé🦀b");
        state.move_caret(-1);
        state.backspace();
        assert_eq!(state.query(), "aéb");
        assert_eq!(state.caret(), 2);
        state.delete_forward();
        assert_eq!(state.query(), "aé");
        state.backspace();
        assert_eq!(state.query(), "a");
        state.move_caret(-1);
        state.delete_forward();
        assert_eq!(state.query(), "");
        state.backspace();
        state.delete_forward();

        state.insert_text("abcd");
        state.move_caret(-99);
        state.select_to(2);
        state.backspace();
        assert_eq!(state.query(), "cd");
        state.select_all();
        state.delete_forward();
        assert_eq!(state.query(), "");
        assert_eq!(state.caret(), 0);
    }

    #[test]
    fn palette_caret_delete_word_in_both_directions() {
        let mut state = PaletteState::new(Vec::new());
        state.insert_text("alpha beta gamma");
        state.delete_word_back();
        assert_eq!(state.query(), "alpha beta ");
        assert_eq!(state.caret(), 11);
        state.delete_word_back();
        assert_eq!(state.query(), "alpha ");
        assert_eq!(state.caret(), 6);

        state.clear();
        state.insert_text("alpha beta gamma");
        state.move_caret(-99);
        state.delete_word_forward();
        assert_eq!(state.query(), "beta gamma");
        state.delete_word_forward();
        assert_eq!(state.query(), "gamma");
        state.delete_word_forward();
        assert_eq!(state.query(), "");
        state.delete_word_forward();
    }

    #[test]
    fn palette_caret_only_mutations_reset_the_result_cursor() {
        let mut state = PaletteState::new(
            (0..12)
                .map(|index| item(&format!("row{index}"), PaletteKind::Command))
                .collect(),
        );
        for _ in 0..4 {
            state.move_by(1, 3);
        }
        let cursor = state.cursor();
        let scroll = state.scroll();
        let visible = state.visible();
        state.move_caret(1);
        state.select_to(0);
        assert_eq!(state.cursor(), cursor);
        assert_eq!(state.scroll(), scroll);
        assert_eq!(state.visible(), visible);

        state.type_char('x');
        assert_eq!(state.cursor(), None);
        assert_eq!(state.scroll(), 0);
        state.select_all();
        state.clear();
        assert_eq!(state.query(), "");
        assert_eq!(state.caret(), 0);
        assert_eq!(state.selection(), None);
    }

    /// A field that is only a sum prints the answer above every row, and the
    /// row Enter would run is that answer rather than the best search hit.
    #[test]
    fn arithmetic_query_prints_the_answer_row_first() {
        let mut state = PaletteState::new(vec![
            command("/help"),
            item("200 ways to win", PaletteKind::Docs),
        ]);
        state.insert_text("200/7.1");
        let rows = state.visible();
        assert_eq!(rows[0].item.kind, PaletteKind::Calc, "{rows:?}");
        assert_eq!(rows[0].item.title, "= 28.1690140845");
        assert_eq!(rows[0].item.subtitle, "200/7.1 · enter copies");
        assert_eq!(
            rows[0].item.action,
            PaletteAction::Calc {
                answer: "28.1690140845".to_string()
            }
        );
        assert_eq!(
            state.selected().map(|row| row.item.kind),
            Some(PaletteKind::Calc)
        );
    }

    /// A sum is not a miss: the card has an answer, so the row that offers a
    /// fresh session never appears under it.
    #[test]
    fn calc_row_suppresses_the_ask_row() {
        let mut state = PaletteState::new(vec![command("/help")]);
        state.insert_text("2+3");
        let rows = state.visible();
        assert_eq!(rows[0].item.title, "= 5", "{rows:?}");
        assert!(
            rows.iter().all(|row| row.item.kind != PaletteKind::Ask),
            "an answer is not a miss: {rows:?}"
        );
    }

    /// A pressed kind chip means "only this kind", so a sum found under a chip
    /// stays a search: the card never answers what the user filtered away.
    #[test]
    fn calc_row_absent_while_a_chip_filters() {
        let mut state = PaletteState::new(vec![command("/help")]);
        state.set_kind_filter(Some(PaletteKind::Command));
        state.insert_text("2+3");
        assert!(
            state
                .visible()
                .iter()
                .all(|row| row.item.kind != PaletteKind::Calc)
        );
    }

    /// A picker is choosing a conversation, and a number is not a
    /// conversation.
    #[test]
    fn calc_row_absent_in_a_picker() {
        let mut state = PaletteState::picking(
            PickFor::NewTopic,
            vec![item("invoices", PaletteKind::Session)],
        );
        state.insert_text("2+3");
        assert!(
            state
                .visible()
                .iter()
                .all(|row| row.item.kind != PaletteKind::Calc)
        );
    }

    /// A bare number is a search term, not a calculation, so it keeps the
    /// ordinary miss behaviour.
    #[test]
    fn bare_number_keeps_the_ordinary_miss_behaviour() {
        let mut state = PaletteState::new(vec![command("/help")]);
        state.insert_text("200");
        let rows = state.visible();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].item.kind, PaletteKind::Ask);
        assert_eq!(rows[0].item.action, PaletteAction::Ask("200".to_string()));
    }

    proptest::proptest! {
        #[test]
        fn seeker_ranking_is_deterministic(query in "[A-Za-z0-9 /?.'-]{0,64}") {
            let skill = PaletteItem::new(
                "/photos",
                "photo tools",
                PaletteKind::Skill,
                PaletteAction::RunSkill("/photos".to_string()),
            )
            .with_description("change theme with a saved workflow");
            let mut state = PaletteState::new(vec![
                command("/help"),
                command("/mission-control"),
                skill,
                item("keyboard bindings", PaletteKind::Docs),
            ]);
            state.insert_text(&query);
            // The live docs merge (#3471) reads a global that the merge
            // tests swap under a lock: hold it across both paints so a
            // random query cannot see the index change mid-comparison.
            let _lock = docs_index::live_test_lock()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let first = state.visible();
            let second = state.visible();
            assert_eq!(first, second);
            if !query.trim().is_empty() {
                if first.len() == 1 && first[0].item.kind == PaletteKind::Ask {
                    assert_eq!(first[0].item.title, query);
                    assert_eq!(first[0].item.action, PaletteAction::Ask(query.clone()));
                } else {
                    assert!(first.iter().all(|row| row.item.kind != PaletteKind::Ask));
                }
            }
        }
    }

    // ---- Live docs index merge (#3471) ----

    /// A miniature live index whose only stem is nonsense no other test
    /// types, so holding the LIVE global cannot leak hits into concurrent
    /// palette tests. `count` sections share the stem, which makes the cap
    /// testable. The shape matches the verified live bundle.
    fn live_fixture(count: usize) -> std::sync::Arc<docs_index::DocsIndex> {
        let mut leaf = serde_json::json!({ "docs": {} });
        let mut docs = serde_json::Map::new();
        let mut urls = Vec::new();
        for i in 0..count {
            leaf["docs"][i.to_string()] = serde_json::json!({ "tf": 1.0 });
            docs.insert(
                i.to_string(),
                serde_json::json!({
                    "id": i.to_string(),
                    "title": format!("Section {i}"),
                    "breadcrumbs": "Live",
                    "body": ""
                }),
            );
            urls.push(format!("features/page-{i}.html#section-{i}"));
        }
        // The trie chain z-q-x-v, built with explicit inserts so no macro
        // key ambiguity can silently rename a node.
        let mut root = leaf;
        for ch in ["v", "x", "q", "z"] {
            let mut parent = serde_json::Map::new();
            parent.insert(ch.to_string(), root);
            root = serde_json::Value::Object(parent);
        }
        let value = serde_json::json!({
            "results_options": { "limit_results": 20 },
            "search_options": {
                "bool": "OR", "expand": true,
                "fields": { "title": 2.0, "body": 1.0, "breadcrumbs": 2.0 }
            },
            "doc_urls": urls,
            "index": {
                "version": "0.9.5", "lang": "English", "ref": "id",
                "pipeline": ["trimmer", "stopWordFilter", "stemmer"],
                "fields": ["title", "body", "breadcrumbs"],
                "index": {
                    "title": { "root": root },
                    "body": { "root": { "docs": {} } },
                    "breadcrumbs": { "root": { "docs": {} } }
                },
                "documentStore": {
                    "save": true, "length": count, "docs": docs, "docInfo": {}
                }
            }
        });
        let bundle = format!(
            "window.search = Object.assign(window.search, JSON.parse('{}'));",
            value.to_string().replace('\\', "\\\\").replace('\'', "\\'")
        );
        std::sync::Arc::new(
            docs_index::DocsIndex::parse(&bundle, "searchindex-palette-test.js")
                .expect("live fixture parses"),
        )
    }

    /// The issue's repro at the card level: a query the catalogue misses
    /// grows a live section row that deep-links to the exact section. The
    /// index-level "remote access" repro lives in docs_index's own tests.
    #[test]
    fn a_live_section_row_answers_a_query_the_catalogue_misses() {
        let _lock = docs_index::live_test_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        docs_index::set_loaded(Some(live_fixture(1)));
        let mut state = PaletteState::new(vec![item("Unrelated", PaletteKind::Docs)]);
        state.insert_text("zqxv");
        let rows = state.visible();
        docs_index::set_loaded(None);
        assert_eq!(rows.len(), 1, "only the live section answers: {rows:?}");
        assert_eq!(rows[0].item.kind, PaletteKind::Docs);
        assert_eq!(
            rows[0].item.action,
            PaletteAction::OpenDocs("/features/page-0.html#section-0".to_string())
        );
        assert_eq!(rows[0].item.subtitle, "Live");
        // Keyword band floor: above subtitle matches, below a title match.
        assert!(
            (700..1000).contains(&rows[0].score),
            "score {}",
            rows[0].score
        );
    }

    /// A catalogue row already carrying the same URL is not duplicated.
    #[test]
    fn a_live_hit_already_in_the_catalogue_is_not_duplicated() {
        let _lock = docs_index::live_test_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        docs_index::set_loaded(Some(live_fixture(1)));
        let catalogue = PaletteItem::new(
            "Section 0",
            "",
            PaletteKind::Docs,
            PaletteAction::OpenDocs("/features/page-0.html#section-0".to_string()),
        )
        .with_keywords("zqxv");
        let mut state = PaletteState::new(vec![catalogue]);
        state.insert_text("zqxv");
        let rows = state.visible();
        docs_index::set_loaded(None);
        assert_eq!(rows.len(), 1, "the same URL prints once: {rows:?}");
        assert_eq!(rows[0].item.title, "Section 0");
    }

    /// The site answers with up to 20 hits; the card keeps the best few,
    /// best rank first.
    #[test]
    fn the_merge_caps_live_rows() {
        let _lock = docs_index::live_test_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        docs_index::set_loaded(Some(live_fixture(12)));
        let mut state = PaletteState::new(Vec::new());
        state.insert_text("zqxv");
        let rows = state.visible();
        docs_index::set_loaded(None);
        assert_eq!(rows.len(), LIVE_DOCS_MAX);
        assert_eq!(
            rows[0].item.action,
            PaletteAction::OpenDocs("/features/page-0.html#section-0".to_string())
        );
        assert!(rows[0].score > rows[LIVE_DOCS_MAX - 1].score);
    }

    /// No index loaded: the card is exactly the offline card, miss row and
    /// all. The fallback needs no error path.
    #[test]
    fn no_index_leaves_the_offline_card_untouched() {
        let _lock = docs_index::live_test_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        docs_index::set_loaded(None);
        let mut state = PaletteState::new(vec![item("Unrelated", PaletteKind::Docs)]);
        state.insert_text("zqxv");
        let rows = state.visible();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].item.kind, PaletteKind::Ask);
    }

    /// Picker mode, a pressed non-Docs chip and the idle field never grow
    /// live rows; the Docs chip does.
    #[test]
    fn the_merge_respects_the_card_mode() {
        let _lock = docs_index::live_test_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        docs_index::set_loaded(Some(live_fixture(1)));
        let has_live = |rows: &[PaletteRow]| {
            rows.iter()
                .any(|r| matches!(r.item.action, PaletteAction::OpenDocs(_)))
        };
        // Idle: no query, no merge.
        assert!(!has_live(&PaletteState::new(Vec::new()).visible()));
        // Picker: conversations only.
        let mut picker = PaletteState::picking(PickFor::NewTopic, Vec::new());
        picker.insert_text("zqxv");
        assert!(!has_live(&picker.visible()));
        // A pressed Command chip drops docs entirely.
        let mut chip = PaletteState::new(Vec::new());
        chip.set_kind_filter(Some(PaletteKind::Command));
        chip.insert_text("zqxv");
        assert!(!has_live(&chip.visible()));
        // The Docs chip keeps them.
        let mut docs_chip = PaletteState::new(Vec::new());
        docs_chip.set_kind_filter(Some(PaletteKind::Docs));
        docs_chip.insert_text("zqxv");
        let rows = docs_chip.visible();
        docs_index::set_loaded(None);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].item.kind, PaletteKind::Docs);
    }

    /// A live hit shares the catalogue's score bands: its floor beats a
    /// subtitle-only catalogue match, and the sort orders them that way.
    #[test]
    fn live_hits_share_the_catalogue_score_bands() {
        let _lock = docs_index::live_test_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        docs_index::set_loaded(Some(live_fixture(1)));
        let subtitle_only = PaletteItem::new(
            "Unrelated",
            "zqxv",
            PaletteKind::Docs,
            PaletteAction::OpenSurface(Surface::Help),
        );
        let mut state = PaletteState::new(vec![subtitle_only]);
        state.insert_text("zqxv");
        let rows = state.visible();
        docs_index::set_loaded(None);
        assert_eq!(rows.len(), 2);
        assert!(matches!(rows[0].item.action, PaletteAction::OpenDocs(_)));
        assert!(rows[0].score > rows[1].score);
    }
}
