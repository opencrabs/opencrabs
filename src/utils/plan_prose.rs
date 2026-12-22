//! The design prose of a session plan, cut into sections.
//!
//! A design plan's `.md` is written under the scaffold in
//! [`super::plan_files`] (`create_design_md`): one `# title`, then a `##`
//! heading per part of the design. Telegram's plan card folds each section
//! into its own expandable (`channels::telegram::plan_card`), and the desktop
//! approval card draws the same sections behind one disclosure (#3542). Both
//! read the split from here, so the two surfaces cannot cut one document at
//! different lines.

/// One top-level section of the session plan `.md` prose (ADR 0005
/// Decision 12): `heading` is the `##` text (`None` for the orphan preamble
/// before the first top-level heading) and `body` is the raw markdown under
/// it, nested `###` headings, lists, and tables included.
#[derive(Debug, Clone, PartialEq)]
pub struct ProseSection {
    /// The `##` text, or `None` for the orphan preamble.
    pub heading: Option<String>,
    /// The raw markdown under the heading.
    pub body: String,
}

/// Split session-plan markdown into per-top-level-heading prose sections
/// (ADR 0005 Decision 12): strip the leading `# …` H1 (the plan title block
/// already carries it), then cut on `##` headings. Text before the first
/// `##` becomes the orphan preamble (`heading: None`). Fenced code lines are
/// never treated as headings. Sections whose body is empty are dropped — a
/// heading with nothing under it has nothing to disclose.
pub fn split_plan_prose(md: &str) -> Vec<ProseSection> {
    let mut raw: Vec<(Option<String>, Vec<&str>)> = vec![(None, Vec::new())];
    let mut in_fence = false;
    let mut seen_content = false;
    let mut h1_stripped = false;
    for line in md.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            seen_content = true;
            raw.last_mut().expect("raw starts non-empty").1.push(line);
            continue;
        }
        if !in_fence {
            if !h1_stripped && !seen_content && trimmed.starts_with("# ") {
                h1_stripped = true;
                seen_content = true;
                continue;
            }
            if let Some(h) = trimmed.strip_prefix("## ") {
                let h = h.trim();
                if !h.is_empty() {
                    raw.push((Some(h.to_string()), Vec::new()));
                    seen_content = true;
                    continue;
                }
            }
        }
        if !trimmed.is_empty() {
            seen_content = true;
        }
        raw.last_mut().expect("raw starts non-empty").1.push(line);
    }
    raw.into_iter()
        .filter_map(|(heading, lines)| {
            let body = lines.join("\n").trim().to_string();
            (!body.is_empty()).then_some(ProseSection { heading, body })
        })
        .collect()
}

/// Prose sections from session-plan markdown text: strips unfilled scaffold
/// lines (empty `**Label:**` fields, bare `N.` steps) and sections that end
/// up empty, so a blank template never renders as hollow headings (#580).
/// Shared by the live-prose loader and the archived-card finalizer (#1158).
pub fn prose_sections_from_md_body(body: &str) -> Option<Vec<ProseSection>> {
    let sections: Vec<ProseSection> = split_plan_prose(body)
        .into_iter()
        .filter_map(|mut sec| {
            let kept: Vec<&str> = sec
                .body
                .lines()
                .filter(|l| !is_empty_scaffold_line(l))
                .collect();
            let new_body = kept.join("\n").trim().to_string();
            (!new_body.is_empty()).then(|| {
                sec.body = new_body;
                sec
            })
        })
        .collect();
    (!sections.is_empty()).then_some(sections)
}

/// True for an unfilled session-plan scaffold line: a bold `**Label:**` field
/// with nothing after it, a bare numbered step `N.` with no text, or an empty
/// `- Done when:` criteria bullet. These are the `create_design_md` template
/// placeholders; hiding them keeps a **partially-filled design template**
/// from rendering as hollow sections while the model works through it (#580,
/// #1145). A filled `Done when: <criterion>` line is real content and stays.
pub fn is_empty_scaffold_line(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() {
        return false;
    }
    let body = t
        .strip_prefix("- ")
        .or_else(|| t.strip_prefix("* "))
        .unwrap_or(t);
    // Empty `**Label:**` field (the colon sits inside the bold markers).
    if body.starts_with("**")
        && let Some(idx) = body.find(":**")
        && body[idx + 3..].trim().is_empty()
    {
        return true;
    }
    // Empty `Done when:` criteria bullet (the scaffold's per-step placeholder).
    if body == "Done when:" {
        return true;
    }
    // Empty `N.` numbered step.
    let digits: String = body.chars().take_while(char::is_ascii_digit).collect();
    if !digits.is_empty()
        && let Some(after) = body[digits.len()..].trim_start().strip_prefix('.')
        && after.trim().is_empty()
    {
        return true;
    }
    false
}
