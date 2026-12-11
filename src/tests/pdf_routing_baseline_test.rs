//! Where the pages of a real PDF corpus go under the hybrid read.
//!
//! Run by hand before the routing is wired into `parse_document`. It answers
//! two questions with numbers instead of guesses: what share of the pages
//! still costs a vision call, and which rule sends each of them there. It is
//! ignored because it reads every PDF under a directory of this machine:
//!
//! ```text
//! PDF_BASELINE_DIR=~/Downloads/reg-libraries/A \
//!     cargo test --locked --profile ci --all-features pdf_routing_baseline -- --ignored --nocapture
//! ```
//!
//! With `PDF_BASELINE_SPOT_DIR` set as well, the pages picked for the
//! false-negative check are rendered into that directory, to be read by hand
//! with vision: a page routed as text-only that carries a figure is the error
//! the routing must not make.

use crate::utils::pdf_graphics::{self, PageGraphics};
use crate::utils::pdf_text_layer::{self, NoTextLayer};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Text-only pages picked for the false-negative check.
const SPOT_CHECK_PAGES: usize = 20;

/// Seed of the pick. Fixed, so every run looks at the same pages.
const SPOT_CHECK_SEED: u64 = 0x9E37_79B9_7F4A_7C15;

/// Where one page goes.
#[derive(Clone, Copy)]
enum Route {
    TextOnly,
    /// To vision, by the first rule that failed, named for the tally.
    Vision(&'static str),
}

/// The routing of every page of one file, in page order.
struct FileRouting {
    routes: Vec<Route>,
    /// Pages routed as text-only whose content stream could not be read.
    unreadable_content_text_only: usize,
    /// Junk share of the pages below the garbage floor, highest first.
    junk_below_floor: Vec<(f64, usize)>,
    /// Why every page went to vision, when one answer covers the file.
    note: String,
}

/// The rule that sends a page to vision, named. Same order as
/// `PageGraphics::vision_reason`, which the test checks it never contradicts.
fn rule(graphics: &PageGraphics, page_text: &str) -> Option<&'static str> {
    if pdf_graphics::figure_caption(page_text).is_some() {
        Some("caption")
    } else if graphics.path_ops >= pdf_graphics::VISUAL_PATH_OPS_MIN {
        Some("path_ops")
    } else if graphics.dense_image_coverage >= pdf_graphics::VISUAL_DENSE_COVERAGE_MIN {
        Some("dense_image")
    } else if graphics.image_coverage >= pdf_graphics::TEXT_ONLY_MAX_IMAGE_COVERAGE {
        Some("image_coverage")
    } else if page_text.trim().chars().count() < pdf_graphics::TEXT_ONLY_MIN_CHARS {
        Some("short_text")
    } else {
        None
    }
}

fn route_file(bytes: &[u8]) -> FileRouting {
    let nothing = |note: String| FileRouting {
        routes: Vec::new(),
        unreadable_content_text_only: 0,
        junk_below_floor: Vec::new(),
        note,
    };
    let Ok(document) = pdf_graphics::load_document(bytes) else {
        return nothing("the document would not load".into());
    };
    let pages = document.get_pages();
    let page_count = pages.len();
    let all_visual = |rule: &'static str, note: String| FileRouting {
        routes: vec![Route::Vision(rule); page_count],
        unreadable_content_text_only: 0,
        junk_below_floor: Vec::new(),
        note,
    };

    let layer = match pdf_text_layer::read_text_layer(bytes, page_count) {
        Err(NoTextLayer::Unreadable) => {
            return all_visual("no text layer: unreadable", String::new());
        }
        Err(NoTextLayer::PageCountMismatch {
            text_pages,
            pdf_pages,
        }) => {
            return all_visual(
                "no text layer: short read",
                format!("the text reader stopped at {text_pages} of {pdf_pages} pages"),
            );
        }
        Err(NoTextLayer::Blank) => {
            return all_visual("no text layer: blank", String::new());
        }
        Err(NoTextLayer::TimedOut) => {
            return all_visual("no text layer: timed out", String::new());
        }
        Ok(layer) => layer,
    };

    let mut routing = FileRouting {
        routes: Vec::with_capacity(page_count),
        unreadable_content_text_only: 0,
        junk_below_floor: Vec::new(),
        note: String::new(),
    };
    for (offset, (_, page_id)) in pages.iter().enumerate() {
        let text = &layer.pages[offset];
        let graphics = pdf_graphics::page_graphics(&document, *page_id);
        let failed = rule(&graphics, text);
        assert_eq!(
            failed.is_some(),
            graphics.vision_reason(text).is_some(),
            "page {}: the baseline and `vision_reason` disagree",
            offset + 1
        );
        routing.routes.push(match failed {
            Some(rule) => Route::Vision(rule),
            None if pdf_text_layer::is_garbage(text) => Route::Vision("garbage text layer"),
            None => {
                if document.get_page_content(*page_id).is_err() {
                    routing.unreadable_content_text_only += 1;
                }
                Route::TextOnly
            }
        });
        let junk = pdf_text_layer::junk_share(text);
        if junk > 0.0 && junk < pdf_text_layer::GARBAGE_JUNK_SHARE_MIN {
            routing.junk_below_floor.push((junk, offset + 1));
        }
    }
    routing.junk_below_floor.sort_by(|a, b| b.0.total_cmp(&a.0));
    routing.junk_below_floor.truncate(3);
    routing
}

#[derive(Default)]
struct Totals {
    files: usize,
    files_unreadable: usize,
    pages: usize,
    text_only: usize,
    visual: BTreeMap<&'static str, usize>,
    /// Text-only pages whose content stream could not be read.
    unreadable_content_text_only: usize,
    /// Junk share below the garbage floor, with file and page. Highest first.
    junk_below_floor: Vec<(f64, String, usize)>,
}

#[test]
#[ignore = "reads a local PDF corpus, opt-in via `cargo test -- --ignored pdf_routing_baseline`"]
fn pdf_routing_baseline() {
    let Some(dir) = std::env::var_os("PDF_BASELINE_DIR") else {
        return;
    };
    let root = PathBuf::from(dir);
    let spot_dir = std::env::var_os("PDF_BASELINE_SPOT_DIR").map(PathBuf::from);

    let mut files = Vec::new();
    collect_pdfs(&root, &mut files);
    assert!(!files.is_empty(), "no PDF under {}", root.display());
    println!(
        "[baseline] corpus {} ({} files)",
        root.display(),
        files.len()
    );

    let mut totals = Totals::default();
    let mut text_only_pages = Vec::new();
    for (file_index, path) in files.iter().enumerate() {
        let name = relative(path, &root);
        let Ok(bytes) = std::fs::read(path) else {
            println!("{name}\tUNREADABLE\tthe file could not be read");
            totals.files_unreadable += 1;
            continue;
        };
        let routing = route_file(&bytes);
        totals.files += 1;
        totals.pages += routing.routes.len();
        totals.unreadable_content_text_only += routing.unreadable_content_text_only;
        totals.junk_below_floor.extend(
            routing
                .junk_below_floor
                .iter()
                .map(|(share, page)| (*share, name.clone(), *page)),
        );

        let mut by_rule = BTreeMap::new();
        for (offset, route) in routing.routes.iter().enumerate() {
            match route {
                Route::TextOnly => text_only_pages.push((file_index, offset + 1)),
                Route::Vision(rule) => {
                    *totals.visual.entry(*rule).or_default() += 1;
                    *by_rule.entry(*rule).or_default() += 1;
                }
            }
        }
        let visual: usize = by_rule.values().sum();
        totals.text_only += routing.routes.len() - visual;
        println!(
            "{name}\tpages={}\ttext_only={}\tvision={visual}\t{}\t{}",
            routing.routes.len(),
            routing.routes.len() - visual,
            list_rules(&by_rule),
            routing.note
        );
    }

    totals.junk_below_floor.sort_by(|a, b| b.0.total_cmp(&a.0));
    totals.junk_below_floor.truncate(5);
    let visual: usize = totals.visual.values().sum();
    let share = |count: usize| 100.0 * count as f64 / totals.pages.max(1) as f64;
    println!();
    println!(
        "[baseline] files={} unreadable={} pages={}",
        totals.files, totals.files_unreadable, totals.pages
    );
    println!(
        "[baseline] text_only={} ({:.1}%) vision={} ({:.1}%)",
        totals.text_only,
        share(totals.text_only),
        visual,
        share(visual)
    );
    println!("[baseline] vision by rule: {}", list_rules(&totals.visual));
    println!(
        "[baseline] text-only pages whose content stream could not be read: {}",
        totals.unreadable_content_text_only
    );
    println!(
        "[baseline] junk share at or above {:.3}: {} pages. Highest below it: {}",
        pdf_text_layer::GARBAGE_JUNK_SHARE_MIN,
        totals
            .visual
            .get("garbage text layer")
            .copied()
            .unwrap_or(0),
        if totals.junk_below_floor.is_empty() {
            "none".to_string()
        } else {
            totals
                .junk_below_floor
                .iter()
                .map(|(junk, name, page)| format!("{junk:.3} ({name} p{page})"))
                .collect::<Vec<_>>()
                .join(", ")
        }
    );

    for (index, (file_index, page)) in sample_of(&text_only_pages).iter().enumerate() {
        let path = &files[*file_index];
        print!(
            "SPOT {:02} {} page {}",
            index + 1,
            relative(path, &root),
            page
        );
        match &spot_dir {
            Some(dir) => {
                let stem = path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .unwrap_or("page");
                let png = dir.join(format!("{index:02}_{stem}-p{page}.png"));
                match render_page(path, *page, &png) {
                    Ok(()) => println!(" -> {}", png.display()),
                    Err(error) => println!(" not rendered: {error}"),
                }
            }
            None => println!(),
        }
    }
}

/// Every PDF under `dir`, nested directories included.
fn collect_pdfs(dir: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            collect_pdfs(&path, files);
        } else if path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
        {
            files.push(path);
        }
    }
}

fn relative(path: &Path, root: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string()
}

fn list_rules(rules: &BTreeMap<&'static str, usize>) -> String {
    if rules.is_empty() {
        return "-".to_string();
    }
    rules
        .iter()
        .map(|(rule, count)| format!("{rule}={count}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `count` pages of `pages`, picked by a seeded shuffle so the check repeats.
fn sample_of(pages: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut sample = pages.to_vec();
    let mut state = SPOT_CHECK_SEED;
    for last in (1..sample.len()).rev() {
        let pick = (xorshift(&mut state) % (last as u64 + 1)) as usize;
        sample.swap(last, pick);
    }
    sample.truncate(SPOT_CHECK_PAGES);
    sample
}

fn xorshift(state: &mut u64) -> u64 {
    let mut value = *state;
    value ^= value >> 12;
    value ^= value << 25;
    value ^= value >> 27;
    *state = value;
    value.wrapping_mul(0x2545_F491_4F6C_DD1D)
}

/// Render page `page` of `pdf` (counted from 1) to `out_png`, through the two
/// renderers the document reader uses: pdfium, then `pdftoppm`.
fn render_page(pdf: &Path, page: usize, out_png: &Path) -> Result<(), String> {
    #[cfg(feature = "pdfium")]
    {
        use pdfium_render::prelude::*;

        if let Ok(pdfium) = crate::utils::pdf_vision::shared_pdfium() {
            let document = pdfium
                .load_pdf_from_file(pdf, None)
                .map_err(|error| error.to_string())?;
            let page = document
                .pages()
                .get((page - 1) as PdfPageIndex)
                .map_err(|error| error.to_string())?;
            let bitmap = page
                .render_with_config(&PdfRenderConfig::new().set_target_width(1400))
                .map_err(|error| error.to_string())?;
            bitmap
                .as_image()
                .map_err(|error| error.to_string())?
                .save(out_png)
                .map_err(|error| error.to_string())?;
            return Ok(());
        }
    }

    let prefix = out_png.with_extension("");
    let output = std::process::Command::new("pdftoppm")
        .args([
            "-png",
            "-r",
            "110",
            "-f",
            &page.to_string(),
            "-l",
            &page.to_string(),
        ])
        .arg(pdf)
        .arg(&prefix)
        .output()
        .map_err(|error| format!("pdftoppm: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "pdftoppm: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let prefix_name = prefix
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("spot");
    let written = crate::utils::pdf_vision::pdftoppm_output_names(prefix_name, page)
        .into_iter()
        .map(|name| prefix.with_file_name(name))
        .find(|candidate| candidate.exists())
        .ok_or_else(|| "pdftoppm wrote no file".to_string())?;
    std::fs::rename(&written, out_png).map_err(|error| error.to_string())
}
