//! What a PDF page draws, beside its text.
//!
//! The text layer alone cannot decide whether a page still needs a vision
//! call. A page can hold a drawing and a caption, and the caption is text. Two
//! signals, both read from the page's own content stream, separate a page that
//! is genuinely text-only from one that carries a figure:
//!
//! * `path_ops`: path-construction operators. A CAD sheet is vector ink, not
//!   an image, so a page with no image object on it can still be a drawing.
//! * `dense_image_coverage`: the fraction of the page covered by image draws
//!   that hold real detail, measured under the current transformation matrix.
//!   Area alone is not ink. A letterhead template and a photograph are both
//!   "one image", and only one of them is worth a vision call.
//!
//! Ported from insight_forge `pdf_page_graphics.rs` (#3383). One difference:
//! an encrypted file is decrypted with the empty user password before it is
//! measured, the way `pdf-extract` does before reading text. Undecrypted, the
//! walk reads ciphertext and a drawing measures as an empty page.

use lopdf::content::Content;
use lopdf::{Dictionary, Document, Object, ObjectId, Stream};

/// How deep Form XObjects may nest before the walk stops descending. Forms
/// can reference each other, and a cycle would otherwise recurse forever.
///
/// Visible to the crate so its test can check that the walk stops at exactly
/// this depth and no deeper.
pub(crate) const MAX_FORM_DEPTH: u8 = 8;

/// How far up the page tree an inherited `/MediaBox` is looked for.
const MAX_PAGE_TREE_DEPTH: u8 = 32;

/// Path-construction operators. `h` (closepath) counts because a closed
/// rectangle drawn as `m l l l h` is one path either way: what is counted is
/// drawing volume, not distinct subpaths.
const PATH_OPERATORS: [&str; 7] = ["m", "l", "c", "v", "y", "re", "h"];

/// Caption lines above which a page is read as a list of figures rather than a
/// page that labels one.
///
/// A contents page can list many figures and carry too little ink to be worth
/// a call. Every page in the upstream corpus that labelled a figure and was
/// still skipped held at most three caption lines, so the cap sits above all
/// of them and below every list page found.
pub const MAX_FIGURE_CAPTIONS: usize = 3;

/// Characters of text layer below which a page is never called text-only.
///
/// A floor, not a measure of how much text a page holds. Its job is to keep a
/// page whose text layer is a stamped header or a page number from being
/// mistaken for a page whose content is text. Swept upstream on 484 pages, the
/// skip share moved from 25.0% at 100 characters to 24.0% here and 19.0% at
/// 800, so the rule is not sensitive to the exact value.
pub const TEXT_ONLY_MIN_CHARS: usize = 200;

/// Raw page area covered by image draws at or above which the vision call is
/// kept, however little detail those draws appear to hold.
///
/// Density is a proxy (compressed bytes per pixel, never a decode), and a
/// sparse rasterised drawing sits on the wrong side of it. Once half the sheet
/// is image the proxy is no longer worth trusting.
pub const TEXT_ONLY_MAX_IMAGE_COVERAGE: f64 = 0.5;

/// Dense image coverage at or above which a page is called visual.
///
/// Swept upstream against 48 hand-labelled pages: at 0.03 the rule scored
/// 95.8% accuracy with recall at 100%. The error budget is asymmetric. A
/// false positive keeps a vision call that would be made anyway, while a false
/// negative drops a drawing out of the document. The threshold is set to miss
/// nothing.
pub const VISUAL_DENSE_COVERAGE_MIN: f64 = 0.03;

/// Path-construction operators at or above which a page is called visual.
///
/// This is the signal that carries CAD sheets. A page of vector drawing sits
/// far below the old floor of 1,000: one corpus page was a profile with
/// hatching, callouts and dimensions, skipped at 924 operators with the figure
/// lost out of the document. Drawings and ruled tables overlap (a drawing at
/// 360 operators, a table at 995), so this is a floor and not a classifier.
/// Above 600 nearly every drawing in the hand-labelled sample is kept while
/// most text pages stay below it.
pub const VISUAL_PATH_OPS_MIN: u32 = 600;

/// Compressed bytes per pixel below which an image XObject is treated as
/// decoration rather than content.
///
/// Measured upstream on 484 pages: letterhead bands and blank page templates
/// sit at 0.006 to 0.019, the smallest genuine figure at 0.108, and
/// photographs run past 0.5. The floor sits in the empty band between them.
pub const MIN_IMAGE_BPP: f64 = 0.02;

/// What is drawn on one page, beside its text.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PageGraphics {
    /// Path-construction operators, including those inside Form XObjects.
    pub path_ops: u32,
    /// Image XObject and inline-image draws.
    pub image_draws: u32,
    /// Page area covered by those draws, 0.0 to 1.0. Overlapping images are
    /// summed and then clamped, so this is an upper bound on the ink: a page
    /// reported below a threshold is genuinely below it.
    pub image_coverage: f64,
    /// As `image_coverage`, counting only draws whose compressed samples hold
    /// enough bytes per pixel to carry real detail.
    pub dense_image_coverage: f64,
    /// Highest compressed bytes-per-pixel seen among this page's image draws.
    pub max_bpp: f64,
}

impl PageGraphics {
    /// Does this page carry something a reader would lose if it were delivered
    /// as text alone?
    ///
    /// Either signal alone is enough, because they describe different
    /// documents. A photograph or a rendered plan arrives as image area. A CAD
    /// export arrives as vector ink with no meaningful image on it at all. A
    /// rule that demanded both would answer "no" for every drawing.
    ///
    /// This answers *is this page a figure*. It does not answer *can the vision
    /// call be skipped*, which also needs to know that the page's text is real.
    pub fn is_visual(&self) -> bool {
        self.dense_image_coverage >= VISUAL_DENSE_COVERAGE_MIN
            || self.path_ops >= VISUAL_PATH_OPS_MIN
    }

    /// Is everything on this page already in its text layer, so that reading
    /// it visually would learn nothing?
    ///
    /// Every term is needed. Text length alone skips the drawing on a page
    /// that is text-dense and graphical at once. `is_visual` alone skips a
    /// page whose only content is rasterised text, because sparse ink is
    /// correctly not a figure.
    ///
    /// The caption term is the one no ink measurement can replace. Both the
    /// path count and the image area are proxies for the ink the walk could
    /// reach, and on a damaged or unreadable stream it reaches far less of it
    /// than the page holds. A page whose own text labels a figure is a figure
    /// page whatever the walk managed to see, so it is never skipped.
    pub fn carries_only_text(&self, page_text: &str) -> bool {
        page_text.trim().chars().count() >= TEXT_ONLY_MIN_CHARS
            && figure_caption(page_text).is_none()
            && !self.is_visual()
            && self.image_coverage < TEXT_ONLY_MAX_IMAGE_COVERAGE
    }

    /// Why a page with a text layer still gets a vision call, or `None` when it
    /// carries only text.
    ///
    /// Names the first rule of `carries_only_text` that fails, in the order a
    /// reader checks them, with the measurement behind it. Without it a call
    /// on a near-empty page could not be told from one on a drawing.
    pub fn vision_reason(&self, page_text: &str) -> Option<String> {
        let text_len = page_text.trim().chars().count();
        if let Some(caption) = figure_caption(page_text) {
            return Some(format!("its text captions a figure: {caption}"));
        }
        if self.path_ops >= VISUAL_PATH_OPS_MIN {
            return Some(format!("{} path operators, a drawing", self.path_ops));
        }
        if self.dense_image_coverage >= VISUAL_DENSE_COVERAGE_MIN {
            return Some(format!(
                "a detailed image covers {:.1}% of the page",
                self.dense_image_coverage * 100.0
            ));
        }
        if self.image_coverage >= TEXT_ONLY_MAX_IMAGE_COVERAGE {
            return Some(format!(
                "images cover {:.1}% of the page",
                self.image_coverage * 100.0
            ));
        }
        if text_len < TEXT_ONLY_MIN_CHARS {
            return Some(format!("its text layer holds only {text_len} characters"));
        }
        None
    }
}

/// The caption of a figure labelled on this page, trimmed, or `None` when the
/// page labels no figure.
///
/// A caption is a line that *starts* with `Figure 7`, `Fig. 3` or
/// `Figure A.1` and then stops or continues with a title. A sentence that
/// merely points at a figure, such as `(see Figure 1)`,
/// `Figure 7 shows the joint` or `Figures 1 and 2`, is prose about a figure
/// that lives somewhere else, and is rejected.
///
/// More than [`MAX_FIGURE_CAPTIONS`] caption lines reads as a list of figures,
/// and the page falls back to the ink rules.
pub fn figure_caption(page_text: &str) -> Option<&str> {
    let mut captions = page_text.lines().filter_map(figure_caption_line);
    let first = captions.next()?;
    let others = captions.count();
    (others < MAX_FIGURE_CAPTIONS).then_some(first)
}

/// Return a caption on a plain line, a markdown list item or inside a table
/// cell. Standalone bold captions lose their decoration. Counting every shape
/// keeps structured contents pages subject to the same list cap.
fn figure_caption_line(line: &str) -> Option<&str> {
    let line = caption_text(line);
    if is_figure_caption(line) {
        return Some(line);
    }
    if !line.starts_with('|') {
        return None;
    }
    line.split('|')
        .map(caption_text)
        .find(|cell| is_figure_caption(cell))
}

/// Text inside the markdown decoration a structurer may put around a caption.
fn caption_text(line: &str) -> &str {
    let line = line.trim();
    let line = line.strip_prefix("- ").unwrap_or(line).trim_start();
    line.strip_prefix("**")
        .and_then(|bold| bold.strip_suffix("**"))
        .map(str::trim)
        .unwrap_or(line)
}

/// Is this line the caption of a figure, rather than prose that names one?
fn is_figure_caption(line: &str) -> bool {
    let line = line.trim_start();
    // `figure` is tried first so that `Figures 1 and 2` is left as `s 1 ...`
    // and fails the separator check below.
    let Some(rest) = strip_prefix_ci(line, "figure").or_else(|| strip_prefix_ci(line, "fig"))
    else {
        return false;
    };
    let rest = rest.strip_prefix('.').unwrap_or(rest);
    let rest = rest.trim_start_matches([' ', '\t']);
    let Some(label_len) = figure_label_len(rest) else {
        return false;
    };
    let Some(tail) = rest.get(label_len..) else {
        return false;
    };
    let trimmed = tail.trim_start();
    if trimmed.is_empty() {
        return true;
    }
    // A dash, a colon or a full stop separates the number from its title. The
    // first byte of the en dash and the em dash is 0xE2 in UTF-8.
    if trimmed
        .as_bytes()
        .first()
        .is_some_and(|first| matches!(first, b'-' | b':' | b'.' | 0xE2))
    {
        return true;
    }
    // The text layer lays a list of figures out in columns, so the caption and
    // its page number arrive separated by a tab or a run of spaces.
    if tail.starts_with('\t') || tail.starts_with("  ") {
        return true;
    }
    // `Figure 7 Birdsmouth joint`, with the title capitalised. A single space
    // and a lowercase word is a sentence that names a figure.
    let mut chars = tail.chars();
    matches!(chars.next(), Some(' ')) && chars.next().is_some_and(|c| c.is_ascii_uppercase())
}

/// Byte length of a figure label at the start of `text`: `1`, `12a`, `4.1`,
/// `C.1`, `12-3`.
fn figure_label_len(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = 0;
    // An annex prefix: `A.1`. Only a letter that is followed by the rest of a
    // label, or `Figures` would be read as `Figure` plus a label.
    if bytes.first().is_some_and(u8::is_ascii_uppercase) {
        match bytes.get(1) {
            Some(b'.') => i = 2,
            Some(next) if next.is_ascii_digit() => i = 1,
            _ => return None,
        }
    }
    let digits = i;
    while bytes.get(i).is_some_and(u8::is_ascii_digit) {
        i += 1;
    }
    if i == digits {
        return None;
    }
    // `4.1`, `12-3`.
    while matches!(bytes.get(i), Some(b'.' | b'-'))
        && bytes.get(i + 1).is_some_and(u8::is_ascii_digit)
    {
        i += 1;
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
    }
    // `12a`.
    if bytes.get(i).is_some_and(u8::is_ascii_lowercase) {
        i += 1;
    }
    Some(i)
}

/// `Some(rest)` when `text` starts with `prefix`, ASCII case-insensitive.
fn strip_prefix_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| text.get(prefix.len()..))
        .flatten()
}

/// Compressed bytes per pixel of an image stream.
///
/// Compressed size against pixel count, never a decode. A letterhead band or a
/// blank template compresses to almost nothing per pixel. A drawing or a
/// photograph does not.
///
/// A stream that declares no pixel dimensions reports infinity, which keeps
/// it, because an image that cannot be measured must not be the reason a
/// drawing is dropped.
fn stream_bpp(stream: &Stream) -> f64 {
    let width = stream
        .dict
        .get(b"Width")
        .ok()
        .and_then(as_f64)
        .unwrap_or(0.0);
    let height = stream
        .dict
        .get(b"Height")
        .ok()
        .and_then(as_f64)
        .unwrap_or(0.0);
    let pixels = width * height;
    if pixels <= 0.0 {
        return f64::INFINITY;
    }
    stream.content.len() as f64 / pixels
}

/// A PDF transformation matrix, `[a b c d e f]`.
type Matrix = [f64; 6];

const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// `m` applied first, then `n`. That is the order the `cm` operator composes
/// in.
fn concat(m: Matrix, n: Matrix) -> Matrix {
    [
        m[0] * n[0] + m[1] * n[2],
        m[0] * n[1] + m[1] * n[3],
        m[2] * n[0] + m[3] * n[2],
        m[2] * n[1] + m[3] * n[3],
        m[4] * n[0] + m[5] * n[2] + n[4],
        m[4] * n[1] + m[5] * n[3] + n[5],
    ]
}

/// Area of the unit square once `m` has been applied to it, in square points.
/// The determinant is signed and a flipped image is still ink, so the absolute
/// value is taken.
fn unit_square_area(m: Matrix) -> f64 {
    (m[0] * m[3] - m[1] * m[2]).abs()
}

fn as_f64(object: &Object) -> Option<f64> {
    match object {
        Object::Integer(value) => Some(*value as f64),
        Object::Real(value) => Some(*value as f64),
        _ => None,
    }
}

fn operands_to_matrix(operands: &[Object]) -> Option<Matrix> {
    if operands.len() != 6 {
        return None;
    }
    let mut matrix = IDENTITY;
    for (slot, operand) in matrix.iter_mut().zip(operands) {
        *slot = as_f64(operand)?;
    }
    Some(matrix)
}

/// Every resource dictionary that applies to a page, nearest first.
///
/// `/Resources` is inheritable through the page tree, so a page that declares
/// none still has the ones its parent node declares.
fn page_resource_dicts(document: &Document, page_id: ObjectId) -> Vec<&Dictionary> {
    let mut dicts = Vec::new();
    if let Ok((own, inherited)) = document.get_page_resources(page_id) {
        if let Some(dict) = own {
            dicts.push(dict);
        }
        for id in inherited {
            if let Ok(dict) = document.get_dictionary(id) {
                dicts.push(dict);
            }
        }
    }
    dicts
}

/// Resolve an XObject name against the resource dictionaries in scope.
fn lookup_xobject<'a>(
    document: &'a Document,
    resources: &[&'a Dictionary],
    name: &[u8],
) -> Option<&'a Stream> {
    for dict in resources {
        let xobjects = dict
            .get(b"XObject")
            .ok()
            .and_then(|object| match object {
                Object::Reference(id) => document.get_object(*id).ok(),
                other => Some(other),
            })
            .and_then(|object| object.as_dict().ok());
        let Some(xobjects) = xobjects else {
            continue;
        };
        if let Ok(object) = xobjects.get(name) {
            let resolved = match object {
                Object::Reference(id) => document.get_object(*id).ok(),
                other => Some(other),
            };
            if let Some(stream) = resolved.and_then(|object| object.as_stream().ok()) {
                return Some(stream);
            }
        }
    }
    None
}

/// Walk one content stream, accumulating into `graphics`.
///
/// `ctm` is the transform in force where this stream is invoked, so a Form
/// XObject's contents are measured in the parent's coordinate space rather
/// than its own.
fn walk(
    document: &Document,
    content: &[u8],
    resources: &[&Dictionary],
    ctm: Matrix,
    depth: u8,
    graphics: &mut PageGraphics,
) {
    // lopdf 0.42 returns Ok with unparseable tokens silently dropped rather
    // than erroring, so this arm is not the path a corrupt page takes today.
    // It is kept against a change in that contract, and it logs, because a
    // page that stopped being measured without saying so would look exactly
    // like a page with nothing on it.
    let decoded = match Content::decode(content) {
        Ok(decoded) => decoded,
        Err(error) => {
            tracing::warn!(
                "[PDF Graphics] Content stream would not decode, page measured as empty: {error}"
            );
            return;
        }
    };

    let mut current = ctm;
    let mut stack: Vec<Matrix> = Vec::new();

    for operation in &decoded.operations {
        match operation.operator.as_str() {
            "q" => stack.push(current),
            "Q" => current = stack.pop().unwrap_or(ctm),
            "cm" => {
                if let Some(matrix) = operands_to_matrix(&operation.operands) {
                    current = concat(matrix, current);
                }
            }
            // An inline image draws the unit square exactly as `Do` does, but
            // it never appears in the XObject dictionary, so a walk that only
            // resolves names would miss it entirely.
            "BI" => {
                graphics.image_draws += 1;
                graphics.image_coverage += unit_square_area(current);
                graphics.dense_image_coverage += unit_square_area(current);
            }
            "Do" => {
                let Some(name) = operation
                    .operands
                    .first()
                    .and_then(|operand| operand.as_name().ok())
                else {
                    continue;
                };
                let Some(stream) = lookup_xobject(document, resources, name) else {
                    continue;
                };
                match stream
                    .dict
                    .get(b"Subtype")
                    .and_then(|subtype| subtype.as_name())
                {
                    Ok(b"Image") => {
                        graphics.image_draws += 1;
                        let area = unit_square_area(current);
                        graphics.image_coverage += area;
                        let bpp = stream_bpp(stream);
                        if bpp > graphics.max_bpp {
                            graphics.max_bpp = bpp;
                        }
                        if bpp >= MIN_IMAGE_BPP {
                            graphics.dense_image_coverage += area;
                        }
                    }
                    Ok(b"Form") if depth < MAX_FORM_DEPTH => {
                        // A form carries its own optional /Matrix, applied
                        // before the CTM in force at the `Do`.
                        let form_matrix = stream
                            .dict
                            .get(b"Matrix")
                            .ok()
                            .and_then(|object| object.as_array().ok())
                            .and_then(|array| operands_to_matrix(array))
                            .unwrap_or(IDENTITY);
                        let mut form_resources = Vec::new();
                        if let Some(own) = stream
                            .dict
                            .get(b"Resources")
                            .ok()
                            .and_then(|object| match object {
                                Object::Reference(id) => document.get_object(*id).ok(),
                                other => Some(other),
                            })
                            .and_then(|object| object.as_dict().ok())
                        {
                            form_resources.push(own);
                        }
                        // A form that declares no resources of its own
                        // inherits the page's, so keep those in scope too.
                        form_resources.extend_from_slice(resources);
                        let contents = stream
                            .decompressed_content()
                            .unwrap_or_else(|_| stream.content.clone());
                        walk(
                            document,
                            &contents,
                            &form_resources,
                            concat(form_matrix, current),
                            depth + 1,
                            graphics,
                        );
                    }
                    _ => {}
                }
            }
            other if PATH_OPERATORS.contains(&other) => graphics.path_ops += 1,
            _ => {}
        }
    }
}

/// Measure the graphics on one page.
///
/// Never fails: an unreadable page reports zero graphics, which is the answer
/// that KEEPS the vision call rather than skipping it, so it degrades towards
/// the existing behaviour instead of dropping content from the document.
///
/// The reachable failure is `get_page_content`: a missing `/Contents` object
/// or a stream that will not decompress. `Content::decode` in `walk` does not
/// error on malformed operators, so its error arm is defensive against a
/// future change in that contract.
pub fn page_graphics(document: &Document, page_id: ObjectId) -> PageGraphics {
    let mut graphics = PageGraphics::default();

    let content = match document.get_page_content(page_id) {
        Ok(content) => content,
        Err(error) => {
            tracing::warn!("[PDF Graphics] Page content unavailable, measured as empty: {error}");
            return graphics;
        }
    };
    let resources = page_resource_dicts(document, page_id);
    walk(document, &content, &resources, IDENTITY, 0, &mut graphics);

    // Coverage is accumulated in square points and only now divided, so an
    // overlapping stack of images is normalised once.
    let page_area = media_box_area(document, page_id);
    if page_area > f64::EPSILON {
        graphics.image_coverage = (graphics.image_coverage / page_area).min(1.0);
        graphics.dense_image_coverage = (graphics.dense_image_coverage / page_area).min(1.0);
    } else {
        graphics.image_coverage = 0.0;
        graphics.dense_image_coverage = 0.0;
    }
    graphics
}

/// Page area in square points, from the page's own `/MediaBox` or the nearest
/// ancestor that declares one. Falls back to A4.
///
/// The media box, not the crop box: coverage thresholds were swept upstream
/// against media-box areas, and moving the denominator would move them.
fn media_box_area(document: &Document, page_id: ObjectId) -> f64 {
    const A4_AREA: f64 = 595.0 * 842.0;

    inherited(document, page_id, b"MediaBox")
        .and_then(|object| box_bounds(document, object))
        .map(|[x0, y0, x1, y1]| (x1 - x0) * (y1 - y0))
        .unwrap_or(A4_AREA)
}

/// A page attribute from the page itself or its nearest ancestor.
fn inherited<'a>(document: &'a Document, page_id: ObjectId, key: &[u8]) -> Option<&'a Object> {
    let mut node = document.get_dictionary(page_id).ok()?;
    for _ in 0..MAX_PAGE_TREE_DEPTH {
        if let Ok(value) = node.get(key) {
            return match value {
                Object::Reference(id) => document.get_object(*id).ok(),
                other => Some(other),
            };
        }
        let parent_id = node.get(b"Parent").and_then(Object::as_reference).ok()?;
        node = document.get_dictionary(parent_id).ok()?;
    }
    None
}

/// `[x0, y0, x1, y1]` of a box, in the order the PDF spec allows either end
/// of each axis to come first.
fn box_bounds(document: &Document, object: &Object) -> Option<[f64; 4]> {
    let resolved = match object {
        Object::Reference(id) => document.get_object(*id).ok()?,
        other => other,
    };
    let values: Vec<f64> = resolved
        .as_array()
        .ok()?
        .iter()
        .filter_map(as_f64)
        .collect();
    if values.len() != 4 {
        return None;
    }
    Some([
        values[0].min(values[2]),
        values[1].min(values[3]),
        values[0].max(values[2]),
        values[1].max(values[3]),
    ])
}

/// Load a PDF for reading, decrypted with the empty user password when it is
/// encrypted.
///
/// Restricted PDFs such as standards are usually encrypted with an owner
/// password only and open with the empty user password, which is what
/// `pdf-extract` tries before reading text. A file that needs a real password
/// stays encrypted. Its text cannot be read either, so both readings of it
/// fail together and the caller sends its pages to vision.
pub fn load_document(pdf_bytes: &[u8]) -> Result<Document, lopdf::Error> {
    let mut document = Document::load_mem(pdf_bytes)?;
    if document.is_encrypted() {
        let _ = document.decrypt("");
    }
    Ok(document)
}
