//! Tests for `utils::pdf_graphics`: the rule that decides whether a page can
//! be read as text alone, and the content-stream walk that measures a page.
//!
//! The rule is driven with hand-built `PageGraphics` values at the exact edge
//! of every threshold, so a threshold that moves takes its edge tests with it.
//! The walk is driven with PDFs built here, because its numbers are only as
//! good as its reading of transforms, forms, resources and inherited boxes.

use crate::utils::pdf_graphics::{
    MAX_FIGURE_CAPTIONS, MAX_FORM_DEPTH, MIN_IMAGE_BPP, PageGraphics, TEXT_ONLY_MAX_IMAGE_COVERAGE,
    TEXT_ONLY_MIN_CHARS, VISUAL_DENSE_COVERAGE_MIN, VISUAL_PATH_OPS_MIN, figure_caption,
    load_document, page_graphics,
};
use lopdf::{Document, Object, Stream, dictionary};

/// What one page of a built test PDF holds.
pub(crate) struct PageSpec {
    /// The page's content stream.
    pub content: String,
    /// Image and form XObjects the page can draw, by name.
    pub xobjects: Vec<(&'static str, Stream)>,
    /// The page's own `/MediaBox`. `None` leaves it to the parent node.
    pub media_box: Option<[i64; 4]>,
}

/// A page that runs `content` and can draw `xobjects`.
fn page(content: &str, xobjects: Vec<(&'static str, Stream)>) -> PageSpec {
    PageSpec {
        content: content.to_string(),
        xobjects,
        media_box: None,
    }
}

fn boxed(values: [i64; 4]) -> Object {
    Object::Array(values.iter().map(|value| Object::Integer(*value)).collect())
}

/// Build a PDF whose pages all inherit `/MediaBox [0 0 100 100]` from their
/// parent node unless a page declares its own. Every page then measures
/// 10,000 square points: a unit square scaled by `n` covers `n * n / 10,000`
/// of it, and a 100 x 100 draw covers all of it.
pub(crate) fn pdf_with_pages(pages: &[PageSpec]) -> Vec<u8> {
    let mut document = Document::with_version("1.5");
    let font_id = document.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let pages_id = document.new_object_id();

    let mut kids = Vec::new();
    for spec in pages {
        let mut xobjects = dictionary! {};
        for (name, stream) in &spec.xobjects {
            let id = document.add_object(stream.clone());
            xobjects.set(name.as_bytes().to_vec(), Object::Reference(id));
        }
        let resources_id = document.add_object(dictionary! {
            "XObject" => xobjects,
            "Font" => dictionary! { "F1" => font_id },
        });
        let content_id = document.add_object(Stream::new(
            dictionary! {},
            spec.content.as_bytes().to_vec(),
        ));
        let mut page = dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
            "Resources" => resources_id,
        };
        if let Some(media_box) = spec.media_box {
            page.set("MediaBox", boxed(media_box));
        }
        kids.push(Object::Reference(document.add_object(page)));
    }

    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Count" => pages.len() as i64,
            "Kids" => Object::Array(kids),
            "MediaBox" => boxed([0, 0, 100, 100]),
        }),
    );
    let catalog_id = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    document.trailer.set("Root", catalog_id);

    let mut bytes = Vec::new();
    document
        .save_to(&mut bytes)
        .expect("a built test PDF serialises");
    bytes
}

/// An image XObject of `width` x `height` pixels that holds `bytes` samples.
fn image(width: i64, height: i64, bytes: usize) -> Stream {
    Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => width,
            "Height" => height,
        },
        vec![0u8; bytes],
    )
}

/// A form XObject that runs `content`, under `matrix` when it has one.
fn form(matrix: Option<[i64; 6]>, content: &str) -> Stream {
    let mut dict = dictionary! {
        "Type" => "XObject",
        "Subtype" => "Form",
        "BBox" => boxed([0, 0, 100, 100]),
    };
    if let Some(matrix) = matrix {
        dict.set(
            "Matrix",
            Object::Array(matrix.iter().map(|value| Object::Integer(*value)).collect()),
        );
    }
    Stream::new(dict, content.as_bytes().to_vec())
}

/// Measure every page of a built PDF, in page order.
fn measure(pages: &[PageSpec]) -> Vec<PageGraphics> {
    let document = load_document(&pdf_with_pages(pages)).expect("a built PDF loads");
    document
        .get_pages()
        .values()
        .map(|page_id| page_graphics(&document, *page_id))
        .collect()
}

/// A draw that fills the whole of a 100 x 100 page.
const FULL_PAGE_DRAW: &str = "q 100 0 0 100 0 0 cm /Im0 Do Q";

// --- the walk ---------------------------------------------------------------

#[test]
fn every_page_of_the_document_is_loaded_and_measured_in_order() {
    let document = load_document(&pdf_with_pages(&[
        page("0 0 m 10 10 l", Vec::new()),
        page("0 0 m 10 10 l 20 0 l", Vec::new()),
    ]))
    .expect("a built PDF loads");
    assert_eq!(document.get_pages().len(), 2);

    let pages = measure(&[
        page("0 0 m 10 10 l", Vec::new()),
        page("0 0 m 10 10 l 20 0 l", Vec::new()),
    ]);
    assert_eq!(pages[0].path_ops, 2);
    assert_eq!(pages[1].path_ops, 3);
}

#[test]
fn path_operators_are_counted_and_no_other_operator_is() {
    // m, l, l, re, h, then a second re. The text, fill and graphics-state
    // operators between them draw nothing that counts.
    let pages = measure(&[page(
        "0 0 m 10 10 l 20 0 l 5 5 10 10 re h q Q BT /F1 12 Tf (x) Tj ET 0 0 50 50 re f",
        Vec::new(),
    )]);
    assert_eq!(pages[0].path_ops, 6);
    assert_eq!(pages[0].image_draws, 0);
    assert_eq!(pages[0].image_coverage, 0.0);
}

#[test]
fn an_empty_page_has_no_graphics() {
    assert_eq!(measure(&[page("", Vec::new())])[0], PageGraphics::default());
}

#[test]
fn a_page_without_a_content_stream_measures_as_empty() {
    let mut document = Document::with_version("1.5");
    let pages_id = document.new_object_id();
    let page_id = document.add_object(dictionary! { "Type" => "Page", "Parent" => pages_id });
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Count" => 1,
            "Kids" => vec![page_id.into()],
            "MediaBox" => boxed([0, 0, 100, 100]),
        }),
    );
    let catalog_id = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    document.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    document
        .save_to(&mut bytes)
        .expect("a built test PDF serialises");

    let document = load_document(&bytes).expect("a built PDF loads");
    assert_eq!(page_graphics(&document, page_id), PageGraphics::default());
}

#[test]
fn a_scaled_image_covers_the_page_area_it_is_drawn_on() {
    // 10 x 10 pixels at one byte per pixel, far above the density floor.
    let pages = measure(&[page(FULL_PAGE_DRAW, vec![("Im0", image(10, 10, 100))])]);
    assert_eq!(pages[0].image_draws, 1);
    assert_eq!(pages[0].image_coverage, 1.0);
    assert_eq!(pages[0].dense_image_coverage, 1.0);
    assert_eq!(pages[0].max_bpp, 1.0);
}

#[test]
fn a_restored_transform_decides_where_the_next_image_lands() {
    // `Q` throws the full-page scale away, so the image is drawn 10 x 10
    // points: one hundredth of the page.
    let pages = measure(&[page(
        "q 100 0 0 100 0 0 cm Q q 10 0 0 10 0 0 cm /Im0 Do Q",
        vec![("Im0", image(10, 10, 100))],
    )]);
    assert_eq!(pages[0].image_draws, 1);
    assert!((pages[0].image_coverage - 0.01).abs() < 1e-9);
}

#[test]
fn a_page_that_declares_its_own_media_box_is_measured_against_it() {
    // The same 10 x 10 point image on a page a quarter of the size.
    let pages = measure(&[PageSpec {
        media_box: Some([0, 0, 50, 50]),
        ..page(
            "q 10 0 0 10 0 0 cm /Im0 Do Q",
            vec![("Im0", image(10, 10, 100))],
        )
    }]);
    assert!((pages[0].image_coverage - 0.04).abs() < 1e-9);
}

#[test]
fn an_image_at_the_bytes_per_pixel_floor_is_dense_and_one_byte_below_is_not() {
    // 200 bytes over 10,000 pixels is exactly the floor.
    let draw = |xobject: Stream| page(FULL_PAGE_DRAW, vec![("Im0", xobject)]);
    let pages = measure(&[draw(image(100, 100, 200)), draw(image(100, 100, 199))]);

    // Both cover the whole page. Only the dense one counts towards the
    // coverage that keeps a vision call.
    assert_eq!(pages[0].image_coverage, 1.0);
    assert_eq!(pages[1].image_coverage, 1.0);
    assert!((pages[0].dense_image_coverage - 1.0).abs() < 1e-9);
    assert_eq!(pages[1].dense_image_coverage, 0.0);
    assert_eq!(pages[0].max_bpp, MIN_IMAGE_BPP);
}

#[test]
fn an_image_that_declares_no_dimensions_is_never_dropped_by_the_density_floor() {
    let pages = measure(&[page(FULL_PAGE_DRAW, vec![("Im0", image(0, 0, 0))])]);
    assert_eq!(pages[0].max_bpp, f64::INFINITY);
    assert!((pages[0].dense_image_coverage - 1.0).abs() < 1e-9);
}

#[test]
fn a_form_is_walked_in_the_space_its_matrix_and_its_caller_put_it_in() {
    // The form scales by 5 and the caller by 10, so the image the form draws
    // is 50 x 50 points. The form declares no resources, so it has to find
    // the image in the page's.
    let pages = measure(&[page(
        "q 10 0 0 10 0 0 cm /Fm0 Do Q",
        vec![
            ("Fm0", form(Some([5, 0, 0, 5, 0, 0]), "0 0 m /Im0 Do")),
            ("Im0", image(10, 10, 100)),
        ],
    )]);
    assert_eq!(pages[0].path_ops, 1);
    assert_eq!(pages[0].image_draws, 1);
    assert!((pages[0].image_coverage - 0.25).abs() < 1e-9);
}

#[test]
fn a_form_that_draws_itself_stops_at_the_depth_limit() {
    // One path operator per level, for as many levels as the limit allows.
    let pages = measure(&[page("/Fm0 Do", vec![("Fm0", form(None, "0 0 m /Fm0 Do"))])]);
    assert_eq!(pages[0].path_ops, u32::from(MAX_FORM_DEPTH));
}

#[test]
fn an_inline_image_counts_as_a_draw() {
    let pages = measure(&[page(
        "q 100 0 0 100 0 0 cm BI /W 10 /H 10 ID 0 1 2 3 4 5 6 7 8 9 EI Q",
        Vec::new(),
    )]);
    assert_eq!(pages[0].image_draws, 1);
    assert_eq!(pages[0].image_coverage, 1.0);
}

// --- the rule ---------------------------------------------------------------

/// Plenty of text by any reading of the floor.
const PLENTY: usize = TEXT_ONLY_MIN_CHARS * 10;

/// Caption lines printed on corpus pages that hold a real drawing. The dashes
/// are written as escapes: these are the shapes a text layer prints.
const CAPTION_SHAPES: &[&str] = &[
    "Figure 1 \u{2014} Stress-strain relationship for axial compression",
    "Figure 6 \u{2014} Crack width calculations \u{2013} non-rectangular tension",
    "Figure 1   An example of altitude correction factors",
    "Figure 3 Typical examples of buildings with re-entrant corners",
    "Figure 8 Wind directions for a rectangular plan building",
    "Figure 2.",
    "Figure 7     Maximum height of building",
    "Figure 4.1.",
    "Figure 7.7.\"",
    "Figure 10.)",
    "Fig. 3a Dimensions of the unit",
    "FIGURE C.1 Arrangement of the test rig",
    "Figure 12-3 Load sets applied to the beam",
];

/// Lines that name a figure from a sentence rather than labelling one.
const PROSE_NAMING_A_FIGURE: &[&str] = &[
    "mitred joint incorporating a rebate (see Figure 1)",
    "Figure 7 shows the results obtained by Imperial College",
    "Figures 1 and 2 give the limiting values",
    "Figure 13 and",
    "Figure 7.5 appropriate to the relevant walls of the inset storey",
    "figure 5 was measured in the laboratory",
    "Fig. 1 shows the arrangement of the rig",
    "In figure 12 the load is applied at midspan",
    "Figure",
    "Figure caption style is set out in clause 6",
];

/// A text layer of `chars` characters that names no figure.
fn prose(chars: usize) -> String {
    let mut text: String = "word "
        .repeat(chars.div_ceil(5))
        .chars()
        .take(chars)
        .collect();
    // The rule trims the text layer, so a trailing fixture space would make an
    // exact-floor case one character shorter than it claims to be.
    if text.ends_with(' ') {
        text.replace_range(text.len() - 1.., "x");
    }
    text
}

/// A page with nothing drawn on it at all.
fn blank() -> PageGraphics {
    PageGraphics::default()
}

/// The text of a page, with `lines` each on a line of their own between two
/// paragraphs of prose.
fn text_with(lines: &[&str]) -> String {
    let body = prose(PLENTY);
    let half = body.len() / 2;
    // `prose` emits ASCII only, so half its byte length always lands on a
    // char boundary. Splitting bytes instead of the str keeps the byte-slice
    // ratchet's str-slicing count at zero, and from_utf8 still validates the
    // assembly instead of trusting the invariant.
    let bytes = body.as_bytes();
    let mut out = bytes[..half].to_vec();
    for line in lines {
        out.push(b'\n');
        out.extend_from_slice(line.as_bytes());
    }
    out.push(b'\n');
    out.extend_from_slice(&bytes[half..]);
    String::from_utf8(out).expect("fixture prose and lines are valid UTF-8")
}

/// A text layer that captions `count` figures, each on a line of its own.
fn captioning(count: usize) -> String {
    let lines: Vec<String> = (1..=count)
        .map(|number| format!("Figure {number} \u{2014} A title from the list of figures"))
        .collect();
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    text_with(&lines)
}

#[test]
fn a_page_of_text_with_nothing_drawn_on_it_is_text_only() {
    assert!(blank().carries_only_text(&prose(PLENTY)));
    assert_eq!(blank().vision_reason(&prose(PLENTY)), None);
}

/// The floor is a floor. A page whose entire text layer is a stamped header
/// must not be mistaken for a page whose content is text.
#[test]
fn a_page_whose_text_is_just_a_header_keeps_its_vision_call() {
    assert!(!blank().carries_only_text(&prose(TEXT_ONLY_MIN_CHARS - 1)));
    assert!(blank().carries_only_text(&prose(TEXT_ONLY_MIN_CHARS)));
    let reason = blank()
        .vision_reason(&prose(TEXT_ONLY_MIN_CHARS - 1))
        .expect("a stamped header needs a vision call");
    assert_eq!(
        reason,
        format!(
            "its text layer holds only {} characters",
            TEXT_ONLY_MIN_CHARS - 1
        )
    );
}

/// A page that is text-dense and graphical at once. Text length alone would
/// call it text-only and drop the figure.
#[test]
fn a_dense_figure_under_a_wall_of_text_keeps_its_vision_call() {
    let below = PageGraphics {
        dense_image_coverage: VISUAL_DENSE_COVERAGE_MIN - f64::EPSILON,
        ..PageGraphics::default()
    };
    let at = PageGraphics {
        dense_image_coverage: VISUAL_DENSE_COVERAGE_MIN,
        ..PageGraphics::default()
    };
    assert!(!below.is_visual());
    assert!(below.carries_only_text(&prose(PLENTY)));
    assert!(at.is_visual());
    assert!(!at.carries_only_text(&prose(PLENTY)));
    let reason = at
        .vision_reason(&prose(PLENTY))
        .expect("a figure needs a vision call");
    assert!(
        reason.contains("a detailed image covers 3.0% of the page"),
        "{reason}"
    );
}

/// A CAD sheet has no meaningful image on it at all, so image area alone
/// would call a drawing sheet text-only.
#[test]
fn a_vector_drawing_under_a_wall_of_text_keeps_its_vision_call() {
    let below = PageGraphics {
        path_ops: VISUAL_PATH_OPS_MIN - 1,
        ..PageGraphics::default()
    };
    let at = PageGraphics {
        path_ops: VISUAL_PATH_OPS_MIN,
        ..PageGraphics::default()
    };
    assert!(!below.is_visual());
    assert!(below.carries_only_text(&prose(PLENTY)));
    assert!(at.is_visual());
    assert!(!at.carries_only_text(&prose(PLENTY)));
    let reason = at
        .vision_reason(&prose(PLENTY))
        .expect("a drawing needs a vision call");
    assert!(
        reason.contains(&format!("{} path operators", VISUAL_PATH_OPS_MIN)),
        "{reason}"
    );
}

/// A page with 924 path operators under 1,543 characters of text, and a real
/// drawing. At a floor of 1,000 it was called text-only and its figure was
/// lost out of the document.
#[test]
fn the_drawing_page_that_used_to_be_skipped_keeps_its_vision_call() {
    let drawing = PageGraphics {
        path_ops: 924,
        ..PageGraphics::default()
    };
    assert!(drawing.is_visual());
    assert!(!drawing.carries_only_text(&prose(1543)));
}

/// Density is a proxy, and a sparse rasterised drawing sits on the wrong side
/// of it. Once half the sheet is image the proxy is no longer trusted.
#[test]
fn a_page_buried_under_a_sparse_raster_keeps_its_vision_call() {
    let letterhead = PageGraphics {
        image_coverage: TEXT_ONLY_MAX_IMAGE_COVERAGE - f64::EPSILON,
        ..PageGraphics::default()
    };
    let buried = PageGraphics {
        image_coverage: TEXT_ONLY_MAX_IMAGE_COVERAGE,
        ..PageGraphics::default()
    };
    assert!(letterhead.carries_only_text(&prose(PLENTY)));
    assert!(
        !buried.is_visual(),
        "half a page of sparse image is not a figure by itself"
    );
    assert!(!buried.carries_only_text(&prose(PLENTY)));
    let reason = buried
        .vision_reason(&prose(PLENTY))
        .expect("a page half image needs a vision call");
    assert!(
        reason.contains("images cover 50.0% of the page"),
        "{reason}"
    );
}

// --- captions ---------------------------------------------------------------

#[test]
fn every_caption_shape_the_corpus_printed_is_read_as_a_caption() {
    for line in CAPTION_SHAPES {
        let page = text_with(&[line]);
        assert!(
            !blank().carries_only_text(&page),
            "not read as a caption: {line:?}"
        );
    }
}

/// A page of clauses that point at figures on other pages stays a text-only
/// page, or every clause page in the library gets a vision call.
#[test]
fn a_sentence_that_names_a_figure_is_not_a_caption() {
    for line in PROSE_NAMING_A_FIGURE {
        let page = text_with(&[line]);
        assert!(
            blank().carries_only_text(&page),
            "read as a caption, should be prose: {line:?}"
        );
    }
}

#[test]
fn a_page_that_caps_a_figure_is_never_read_as_text_only() {
    let caption = "Figure 4 \u{2014} Maximum threaded portion of the shank";
    let page = text_with(&[caption]);
    assert_eq!(figure_caption(&page), Some(caption));
    assert!(!blank().carries_only_text(&page));
    let reason = blank()
        .vision_reason(&page)
        .expect("a caption needs a vision call");
    assert_eq!(reason, format!("its text captions a figure: {caption}"));
}

#[test]
fn a_caption_is_found_in_bold_on_a_list_item_and_inside_a_table_cell() {
    let caption = "Figure 7 \u{2014} Three-way adjustment of fixings";
    assert_eq!(figure_caption(&format!("**{caption}**")), Some(caption));
    assert_eq!(figure_caption(&format!("- {caption}")), Some(caption));
    assert_eq!(figure_caption(&format!("- **{caption}**")), Some(caption));
    assert_eq!(
        figure_caption(&format!("| {caption} | 12 |")),
        Some(caption)
    );
    assert_eq!(
        figure_caption(&format!("| Part | {caption} | 12 |")),
        Some(caption)
    );
}

/// A page that labels three figures is still a figure page. The fourth
/// caption makes it a list of figures, and a list has no ink to read.
#[test]
fn the_cap_sits_between_a_figure_page_and_a_list() {
    let figure_page = captioning(MAX_FIGURE_CAPTIONS);
    assert!(figure_caption(&figure_page).is_some());
    assert!(!blank().carries_only_text(&figure_page));

    let list = captioning(MAX_FIGURE_CAPTIONS + 1);
    assert_eq!(figure_caption(&list), None);
    assert!(blank().carries_only_text(&list));
    assert_eq!(blank().vision_reason(&list), None);
}

#[test]
fn a_markdown_list_of_figures_keeps_the_cap() {
    let entries = |count: usize| -> Vec<String> {
        (1..=count)
            .map(|number| format!("- Figure {number} \u{2014} A contents entry"))
            .collect()
    };
    let page_of = |lines: &[String]| -> String {
        text_with(&lines.iter().map(String::as_str).collect::<Vec<_>>())
    };

    assert!(!blank().carries_only_text(&page_of(&entries(MAX_FIGURE_CAPTIONS))));

    let list = entries(MAX_FIGURE_CAPTIONS + 1);
    assert_eq!(figure_caption(&page_of(&list)), None);
    assert!(blank().carries_only_text(&page_of(&list)));
}

/// Structuring the text layer can move a contents entry into a markdown table
/// cell. It still counts toward the list cap.
#[test]
fn a_caption_inside_a_table_row_counts_toward_the_cap() {
    let page = text_with(&[
        "Figure 1 \u{2014} Birdsmouth joint 6",
        "Figure 2 \u{2014} Water run-off and management 24",
        "Figure 3 \u{2014} Loadbearing fixing 27",
        "|  |  | Figure 4 \u{2014} Restraint fixing at compression joint |  | 29 |",
    ]);
    assert_eq!(figure_caption(&page), None);
    assert!(blank().carries_only_text(&page));
}
