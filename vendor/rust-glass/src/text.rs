//! Text layout. Text uses the interface font of the platform, shaped by
//! cosmic-text. Layouts are cached, so laying out the same text every frame
//! is cheap.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use unicode_script::Script;
use unicode_segmentation::UnicodeSegmentation;

use cosmic_text::{
    Align as CtAlign, Attrs, Buffer, CacheKey, CacheKeyFlags, Family, FontSystem, Metrics, Shaping,
    SwashCache, SwashContent, Weight as CtWeight, Wrap, fontdb,
    Fallback, PlatformFallback,
};


use crate::geometry::{Vec2, vec2};
use crate::icon::Icon;

pub(crate) const ATLAS_SIZE: u32 = 2048;
/// The glyph atlas grows to this size before it is ever cleared.
pub(crate) const MAX_ATLAS_SIZE: u32 = 4096;
pub(crate) const SPRITE_ATLAS_SIZE: u32 = 1024;
/// Largest glyph and icon rasterized for the atlas, in pixels. Larger ones
/// are drawn from this size, scaled up.
pub(crate) const MAX_RASTER_PX: f32 = 768.0;

/// The font size text is laid out at, in pixels: `px`, within limits the
/// shaper works with, whatever an app or an animation passes. `max` turns NaN
/// into the lower limit, where `clamp` would keep it.
#[allow(clippy::manual_clamp)]
fn layout_px(px: f32) -> f32 {
    px.max(0.5).min(16_384.0)
}

/// Byte offset of each line of `text`, split where cosmic-text splits it: at
/// `\n`, `\r`, and the two of them in either order.
fn line_starts(text: &str) -> Vec<usize> {
    let bytes = text.as_bytes();
    let mut starts = vec![0];
    let mut i = 0;
    while i < bytes.len() {
        i += match (bytes[i], bytes.get(i + 1)) {
            (b'\n', Some(b'\r')) | (b'\r', Some(b'\n')) => 2,
            (b'\n' | b'\r', _) => 1,
            _ => {
                i += 1;
                continue;
            }
        };
        starts.push(i);
    }
    starts
}

/// Font weight.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Weight {
    /// 400.
    #[default]
    Regular,
    /// 500.
    Medium,
    /// 600.
    Semibold,
    /// 700.
    Bold,
    /// 800. Large titles use it.
    Heavy,
}

impl Weight {
    fn value(self) -> u16 {
        match self {
            Weight::Regular => 400,
            Weight::Medium => 500,
            Weight::Semibold => 600,
            Weight::Bold => 700,
            Weight::Heavy => 800,
        }
    }
}

/// Horizontal alignment of wrapped lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum TextAlign {
    /// Lines start at the left edge.
    #[default]
    Left,
    /// Lines are centered.
    Center,
    /// Lines end at the right edge.
    Right,
}

/// How text is set: size, weight, font and wrapping.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextStyle {
    /// Font size in points.
    pub size: f32,
    /// Font weight.
    pub weight: Weight,
    /// Use the monospace font.
    pub mono: bool,
    /// Wrap lines at this width in points. `None` keeps one line.
    pub wrap: Option<f32>,
    /// Alignment of wrapped lines.
    pub align: TextAlign,
    /// Font family by name, in place of the interface font.
    pub family: Option<&'static str>,
    /// Use the italic cut of the family.
    pub italic: bool,
    /// Ends a line that is longer than this width, in points, with an
    /// ellipsis. `None` shows all of it.
    pub truncate: Option<f32>,
}

impl TextStyle {
    /// Creates a regular, unwrapped style of `size` points.
    pub const fn new(size: f32) -> Self {
        Self {
            size,
            weight: Weight::Regular,
            mono: false,
            wrap: None,
            align: TextAlign::Left,
            truncate: None,
            family: None,
            italic: false,
        }
    }
    /// Keeps the text within `width` points: a line that is longer ends
    /// with an ellipsis.
    pub fn truncate(mut self, width: f32) -> Self {
        self.truncate = Some(width.max(0.0));
        self
    }
    /// Sets the weight.
    pub const fn weight(mut self, weight: Weight) -> Self {
        self.weight = weight;
        self
    }
    /// Uses the monospace font.
    pub fn mono(mut self) -> Self {
        self.mono = true;
        self
    }
    /// Uses the font `family`, if it is installed.
    pub fn family(mut self, family: &'static str) -> Self {
        self.family = Some(family);
        self
    }
    /// Uses the italic cut.
    pub fn italic(mut self) -> Self {
        self.italic = true;
        self
    }
    /// Wraps lines at `width` points.
    pub fn wrap(mut self, width: f32) -> Self {
        self.wrap = Some(width);
        self
    }
    /// Sets the alignment of wrapped lines.
    pub fn align(mut self, align: TextAlign) -> Self {
        self.align = align;
        self
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Glyph {
    /// Pen position in points, relative to the layout origin. `y` is the baseline.
    pub pos: Vec2,
    font: fontdb::ID,
    glyph: u16,
    weight: CtWeight,
    flags: CacheKeyFlags,
}

#[derive(Clone, Debug)]
pub(crate) struct Line {
    pub top: f32,
    pub height: f32,
    /// Byte range in the source text.
    pub start: usize,
    pub end: usize,
    /// (byte offset, x) for every cursor stop on the line, in order.
    pub stops: Vec<(usize, f32)>,
}

/// Text that has been shaped and laid out. Paint it with
/// [`Painter::text`](crate::Painter::text).
#[derive(Clone, Debug)]
pub struct TextLayout {
    /// Size of the laid out text in points.
    pub size: Vec2,
    /// Font size it was laid out at.
    pub font_size: f32,
    /// Distance from the top to the baseline of the first line, in points.
    pub baseline: f32,
    pub(crate) glyphs: Vec<Glyph>,
    pub(crate) lines: Vec<Line>,
}

impl TextLayout {
    /// Returns the caret before byte `index` as `(x, top, height)`.
    pub fn caret(&self, index: usize) -> (f32, f32, f32) {
        for (i, l) in self.lines.iter().enumerate() {
            let last = i + 1 == self.lines.len();
            if index <= l.end || last {
                let next_starts_here = !last && self.lines[i + 1].start == index && index == l.end;
                if next_starts_here {
                    continue;
                }
                let x = l.stops.iter().rev().find(|s| s.0 <= index).map_or(0.0, |s| s.1);
                return (x, l.top, l.height);
            }
        }
        (0.0, 0.0, self.font_size * 1.3)
    }

    /// Returns the byte index closest to `point`.
    pub fn hit(&self, point: Vec2) -> usize {
        let p = point;
        let Some(line) = self.lines.iter().find(|l| p.y < l.top + l.height).or(self.lines.last()) else {
            return 0;
        };
        let mut best = (f32::MAX, line.start);
        for &(i, x) in &line.stops {
            let d = (x - p.x).abs();
            if d < best.0 {
                best = (d, i);
            }
        }
        best.1
    }
}

/// Where a rasterized glyph lives in its atlas.
#[derive(Clone, Copy, Debug)]
pub(crate) struct AtlasEntry {
    pub uv: [f32; 4],
    pub offset: Vec2,
    pub size: Vec2,
    pub color: bool,
}

pub(crate) struct AtlasUpload {
    pub color: bool,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>,
}

/// The same picture with one empty pixel on every side.
fn with_border(data: &[u8], w: u32, h: u32, bpp: usize) -> Vec<u8> {
    let (row, wide) = (w as usize * bpp, (w as usize + 2) * bpp);
    let mut out = vec![0; wide * (h as usize + 2)];
    for (from, to) in data.chunks_exact(row).zip(out.chunks_exact_mut(wide).skip(1)) {
        to[bpp..bpp + row].copy_from_slice(from);
    }
    out
}

struct Shelf {
    size: u32,
    x: u32,
    y: u32,
    row: u32,
}

impl Shelf {
    fn new(size: u32) -> Self {
        Self { size, x: 1, y: 1, row: 0 }
    }
    fn allocate(&mut self, w: u32, h: u32) -> Option<(u32, u32)> {
        if self.x + w + 1 > self.size {
            self.x = 1;
            self.y += self.row + 1;
            self.row = 0;
        }
        if self.y + h + 1 > self.size || w + 2 > self.size {
            return None;
        }
        let at = (self.x, self.y);
        self.x += w + 1;
        self.row = self.row.max(h);
        Some(at)
    }
}

/// Blurs of glyphs are rounded to this many pixels, so that one which changes
/// little by little does not fill the atlas.
const SOFT_STEP: f32 = 0.5;

/// A single channel picture under a Gaussian blur of deviation `sigma`, with
/// the room it spreads into added on every side. Returns that room as well.
fn gaussian(data: &[u8], w: usize, h: usize, sigma: f32) -> (Vec<u8>, usize) {
    let pad = (sigma * 3.0).ceil() as usize;
    let weights: Vec<f32> = (0..=pad * 2)
        .map(|i| (-(i as f32 - pad as f32).powi(2) / (2.0 * sigma * sigma)).exp())
        .collect();
    let total: f32 = weights.iter().sum();
    let (wide, high) = (w + pad * 2, h + pad * 2);
    let mut rows = vec![0.0f32; wide * h];
    for y in 0..h {
        for x in 0..w {
            let v = data[y * w + x] as f32;
            if v > 0.0 {
                for (i, weight) in weights.iter().enumerate() {
                    rows[y * wide + x + i] += v * weight / total;
                }
            }
        }
    }
    let mut out = vec![0.0f32; wide * high];
    for y in 0..h {
        for (i, weight) in weights.iter().enumerate() {
            for x in 0..wide {
                out[(y + i) * wide + x] += rows[y * wide + x] * weight / total;
            }
        }
    }
    (out.into_iter().map(|v| v.round().min(255.0) as u8).collect(), pad)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Key {
    Glyph(CacheKey),
    /// A blurred glyph, with its blur in [`SOFT_STEP`]s.
    Soft(CacheKey, u16),
    /// Icon, pixel size and line width in tenths of a unit.
    Icon(Icon, u32, u16),
}

/// Lays out text and keeps the fonts. Reach it through
/// [`Context::text`](crate::Context::text).
pub struct TextEngine {
    pub(crate) fonts: FontSystem,
    swash: SwashCache,
    buffer: Buffer,
    /// Layouts by key, with the frame and time they were last used.
    layouts: HashMap<u64, (Rc<TextLayout>, u64, f64)>,
    retention: f64,
    time: f64,
    atlas: HashMap<Key, Option<AtlasEntry>>,
    shelf: Shelf,
    sprite_shelf: Shelf,
    pub(crate) uploads: Vec<AtlasUpload>,
    /// The weight asked for in place of one a family doesn't have.
    weights: HashMap<(String, u16), u16>,
    /// Family name of the interface font. Change it after
    /// [`TextEngine::add_font`] to use your own font.
    pub sans: String,
    /// Family used from 20 points up, when set.
    pub display: Option<String>,
    /// Family name of the monospace font.
    pub mono: String,
    /// Family of the colour emoji. Without it they come from the system.
    pub emoji: String,
    frame: u64,
    full: bool,
    ppp: f32,
    /// Width and height of the glyph atlas in pixels.
    pub(crate) atlas_size: u32,
    /// The atlases were emptied since the renderer last uploaded, so what it
    /// shows from the last frame is no longer valid.
    pub(crate) atlas_reset: bool,
    grown: bool,
}

/// Whether a grapheme is drawn as a colour emoji by default.
fn is_emoji(grapheme: &str) -> bool {
    if grapheme.contains('\u{FE0E}') {
        return false;
    }
    if grapheme.contains('\u{FE0F}') {
        return true;
    }
    matches!(
        grapheme.chars().next().map_or(0, u32::from),
        0x1F004 | 0x1F0CF | 0x1F18E | 0x1F191..=0x1F19A | 0x1F1E6..=0x1FAFF
            | 0x231A..=0x231B | 0x23E9..=0x23EC | 0x23F0 | 0x23F3 | 0x25FD..=0x25FE
            | 0x2614..=0x2615 | 0x2648..=0x2653 | 0x267F | 0x2693 | 0x26A1 | 0x26AA..=0x26AB
            | 0x26BD..=0x26BE | 0x26C4..=0x26C5 | 0x26CE | 0x26D4 | 0x26EA | 0x26F2..=0x26F3
            | 0x26F5 | 0x26FA | 0x26FD | 0x2705 | 0x270A..=0x270B | 0x2728 | 0x274C | 0x274E
            | 0x2753..=0x2755 | 0x2757 | 0x2795..=0x2797 | 0x27B0 | 0x27BF | 0x2B1B..=0x2B1C
            | 0x2B50 | 0x2B55
    )
}

/// Whether a family is one of emoji, by its name. The one for the keys of the
/// system has a name with a dot, and is not.
fn is_emoji_family(name: &str) -> bool {
    let lower = name.to_lowercase();
    !name.starts_with('.') && ["moji", "joypixels"].iter().any(|word| lower.contains(word))
}

/// Emoji fonts made to stand in for another often take its name, such as "Segoe UI
/// Emoji", and then only the one loaded first is ever drawn. Those of `ids` that
/// share their name with another font get the name of their file next to it.
fn set_apart(db: &mut fontdb::Database, ids: &[fontdb::ID]) {
    for &id in ids {
        let Some(mut face) = db.face(id).cloned() else { continue };
        let Some((name, language)) = face.families.first().cloned() else { continue };
        let path = match &face.source {
            fontdb::Source::File(path) | fontdb::Source::SharedFile(path, _) => path.clone(),
            fontdb::Source::Binary(_) => continue,
        };
        let taken = db
            .faces()
            .any(|f| !ids.contains(&f.id) && f.families.iter().any(|x| x.0 == name));
        if !is_emoji_family(&name) || !taken {
            continue;
        }
        let file = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        db.remove_face(id);
        face.families = vec![(format!("{name} ({file})"), language)];
        db.push_face_info(face);
    }
}

/// Gives the bold faces of San Francisco their weight. Their files say 600, the
/// weight of its semibold, so bold text would find no face.
fn name_bold_faces(db: &mut fontdb::Database) {
    let wrong: Vec<fontdb::FaceInfo> = db
        .faces()
        .filter(|f| f.weight == CtWeight::SEMIBOLD && f.post_script_name.starts_with("SF"))
        .filter(|f| f.post_script_name.ends_with("-Bold") || f.post_script_name.ends_with("-BoldItalic"))
        .cloned()
        .collect();
    for mut face in wrong {
        db.remove_face(face.id);
        face.weight = CtWeight::BOLD;
        db.push_face_info(face);
    }
}

/// The platform fallback, with Apple Color Emoji ahead of the system emoji.
struct AppleFirst;

impl Fallback for AppleFirst {
    fn common_fallback(&self) -> &'static [&'static str] {
        static LIST: std::sync::OnceLock<Vec<&'static str>> = std::sync::OnceLock::new();
        LIST.get_or_init(|| {
            let mut list = vec!["Apple Color Emoji"];
            list.extend_from_slice(PlatformFallback.common_fallback());
            list
        })
    }

    fn forbidden_fallback(&self) -> &'static [&'static str] {
        PlatformFallback.forbidden_fallback()
    }

    fn script_fallback(&self, script: Script, locale: &str) -> &'static [&'static str] {
        PlatformFallback.script_fallback(script, locale)
    }
}

impl Default for TextEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl TextEngine {
    /// Loads the system fonts and picks the interface font of the platform.
    pub fn new() -> Self {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        // The fonts the user installed only for themselves.
        if let Some(home) = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }) {
            let theirs: Vec<fontdb::ID> = db
                .faces()
                .filter(|f| match &f.source {
                    fontdb::Source::File(path) | fontdb::Source::SharedFile(path, _) => {
                        path.starts_with(&home)
                    }
                    fontdb::Source::Binary(_) => false,
                })
                .map(|f| f.id)
                .collect();
            set_apart(&mut db, &theirs);
        }
        name_bold_faces(&mut db);
        let has =
            |db: &fontdb::Database, name: &str| db.faces().any(|f| f.families.iter().any(|x| x.0 == name));
        let pick =
            |db: &fontdb::Database, names: &[&str]| names.iter().find(|n| has(db, n)).map(|n| n.to_string());
        // The platform's own interface font, so text matches other native apps.
        let sans = pick(
            &db,
            &[
                "SF Pro Text",
                ".SF NS",
                "Inter",
                "Segoe UI Variable",
                "Segoe UI",
                "Cantarell",
                "Noto Sans",
                "DejaVu Sans",
                "Arial",
            ],
        )
        .unwrap_or_else(|| "sans-serif".into());
        let mono = pick(
            &db,
            &["SF Mono", "Cascadia Mono", "Consolas", "JetBrains Mono", "Menlo", "DejaVu Sans Mono"],
        )
        .unwrap_or_else(|| "monospace".into());
        Self::with_fonts(db, sans, mono)
    }

    /// An engine without fonts, for a nested window that borrows the one of
    /// the window around it while it runs.
    pub(crate) fn empty() -> Self {
        Self::with_fonts(fontdb::Database::new(), String::new(), String::new())
    }

    fn with_fonts(db: fontdb::Database, sans: String, mono: String) -> Self {
        let fonts = FontSystem::new_with_locale_and_db_and_fallback("en-US".into(), db, AppleFirst);
        let buffer = Buffer::new_empty(Metrics::new(16.0, 20.0));
        Self {
            fonts,
            swash: SwashCache::new(),
            buffer,
            layouts: HashMap::new(),
            weights: HashMap::new(),
            atlas: HashMap::new(),
            shelf: Shelf::new(ATLAS_SIZE),
            sprite_shelf: Shelf::new(SPRITE_ATLAS_SIZE),
            uploads: Vec::new(),
            sans,
            display: None,
            mono,
            emoji: "Apple Color Emoji".into(),
            frame: 0,
            full: false,
            ppp: 1.0,
            retention: 30.0,
            time: 0.0,
            atlas_size: ATLAS_SIZE,
            atlas_reset: false,
            grown: false,
        }
    }

    /// Adds a font file. Its family becomes available by name.
    pub fn add_font(&mut self, bytes: Vec<u8>) {
        self.fonts.db_mut().load_font_data(bytes);
        self.fonts_changed();
    }

    /// Adds a font compiled into the program, without copying it.
    pub fn add_static_font(&mut self, bytes: &'static [u8]) {
        self.fonts.db_mut().load_font_source(fontdb::Source::Binary(std::sync::Arc::new(bytes)));
        self.fonts_changed();
    }

    /// Adds a font file, read from the disk as it is needed. With a `family` it goes
    /// by that name instead of its own. Returns whether there is a font in it.
    pub fn add_font_file(&mut self, path: &std::path::Path, family: Option<&str>) -> bool {
        let db = self.fonts.db_mut();
        let ids = db.load_font_source(fontdb::Source::File(path.to_path_buf()));
        for id in ids.iter().filter(|_| family.is_some()) {
            if let (Some(mut face), Some(family)) = (db.face(*id).cloned(), family) {
                db.remove_face(*id);
                face.families = vec![(family.to_string(), fontdb::Language::English_UnitedStates)];
                db.push_face_info(face);
            }
        }
        if family.is_none() {
            set_apart(db, &ids);
        }
        self.fonts_changed();
        !ids.is_empty()
    }

    /// The families of the font file at `path`, if it was added.
    pub fn families_in(&self, path: &std::path::Path) -> Vec<String> {
        let from = |f: &&fontdb::FaceInfo| match &f.source {
            fontdb::Source::File(file) => file == path,
            fontdb::Source::SharedFile(file, _) => file == path,
            _ => false,
        };
        let faces = self.fonts.db().faces().filter(from);
        faces.filter_map(|f| f.families.first().map(|x| x.0.clone())).collect()
    }

    /// The families whose emoji come out in colour. Some fonts store them in ways
    /// that can't be drawn, so each one is tried.
    pub fn emoji_families(&mut self) -> Vec<String> {
        let faces: Vec<(fontdb::ID, CtWeight, String)> = self
            .fonts
            .db()
            .faces()
            .filter_map(|f| Some((f.id, f.weight, f.families.first()?.0.clone())))
            .filter(|f| is_emoji_family(&f.2))
            .collect();
        let mut families = Vec::new();
        for (id, weight, family) in faces {
            if !families.contains(&family) && self.draws_emoji(id, weight) {
                families.push(family);
            }
        }
        families
    }

    fn draws_emoji(&mut self, id: fontdb::ID, weight: CtWeight) -> bool {
        let Some(font) = self.fonts.get_font(id, weight) else { return false };
        let glyph = font.as_swash().charmap().map('\u{1F600}');
        let (key, ..) = CacheKey::new(id, glyph, 32.0, (0.0, 0.0), weight, CacheKeyFlags::empty());
        let image = self.swash.get_image_uncached(&mut self.fonts, key);
        glyph != 0
            && image.is_some_and(|image| {
                matches!(image.content, SwashContent::Color) && image.data.iter().any(|&v| v > 0)
            })
    }

    fn fonts_changed(&mut self) {
        name_bold_faces(self.fonts.db_mut());
        self.weights.clear();
        self.layouts.clear();
    }

    /// The weight to ask `family` for: the one wanted, or else the nearest it has.
    /// Shaping takes only faces of the exact weight, and would leave the family
    /// for another font altogether.
    fn weight_in(&mut self, family: &str, wanted: u16) -> u16 {
        if let Some(found) = self.weights.get(&(family.to_string(), wanted)) {
            return *found;
        }
        let faces: Vec<(fontdb::ID, u16)> = self
            .fonts
            .db()
            .faces()
            .filter(|f| f.families.iter().any(|x| x.0 == family))
            .map(|f| (f.id, f.weight.0))
            .collect();
        let has = faces.iter().any(|f| f.1 == wanted)
            // A variable font draws every weight of its range.
            || faces.iter().any(|f| {
                let font = self.fonts.get_font(f.0, CtWeight(f.1));
                let axis = font.and_then(|font| {
                    let axis = font.as_swash().variations().find_by_tag(u32::from_be_bytes(*b"wght"))?;
                    Some(axis.min_value()..=axis.max_value())
                });
                axis.is_some_and(|range| range.contains(&f32::from(wanted)))
            });
        let nearest = faces.iter().map(|f| f.1).min_by_key(|w| w.abs_diff(wanted));
        let found = if has { wanted } else { nearest.unwrap_or(wanted) };
        self.weights.insert((family.to_string(), wanted), found);
        found
    }

    /// Whether any loaded face belongs to `family`.
    pub fn has_family(&self, family: &str) -> bool {
        self.fonts.db().faces().any(|f| f.families.iter().any(|x| x.0 == family))
    }

    /// Keeps layouts that are not drawn for at least `keep`. A layout is
    /// dropped only when both this time and 240 frames have passed since it
    /// was last used. The default is 30 seconds.
    pub fn set_retention(&mut self, keep: std::time::Duration) {
        self.retention = keep.as_secs_f64();
    }

    /// Number of laid out texts in the cache.
    pub fn cached_layouts(&self) -> usize {
        self.layouts.len()
    }

    /// Lays text out for `ppp` pixels per point from here on, within a frame.
    pub(crate) fn set_scale(&mut self, ppp: f32) {
        self.ppp = ppp;
    }

    pub(crate) fn begin_frame(&mut self, ppp: f32, time: f64) {
        self.frame += 1;
        self.time = time;
        if ppp != self.ppp {
            self.ppp = ppp;
            self.layouts.clear();
            self.full = true;
        }
        if self.full {
            // Start over with an empty atlas; visible glyphs are rasterized again
            // during this frame.
            self.full = false;
            self.atlas.clear();
            self.shelf = Shelf::new(self.atlas_size);
            self.sprite_shelf = Shelf::new(SPRITE_ATLAS_SIZE);
            self.uploads.clear();
            self.atlas_reset = true;
        }
        if self.frame.is_multiple_of(240) {
            let (f, now, keep) = (self.frame, self.time, self.retention);
            // A budget keeps text that changes all the time, such as a clock,
            // from filling memory while the time limit has not passed.
            let keep = if self.layouts.len() > 20_000 { 0.0 } else { keep };
            self.layouts.retain(|_, v| f - v.1 < 240 || now - v.2 < keep);
        }
    }

    /// Lays out `text` in `style`. Results are cached.
    pub fn layout(&mut self, text: &str, style: &TextStyle) -> Rc<TextLayout> {
        let st = style;
        let mut h = std::hash::DefaultHasher::new();
        text.hash(&mut h);
        self.ppp.to_bits().hash(&mut h);
        st.size.to_bits().hash(&mut h);
        st.weight.hash(&mut h);
        // The families are public, so an app may change them at any time.
        if st.mono { &self.mono } else { &self.sans }.hash(&mut h);
        self.display.hash(&mut h);
        self.emoji.hash(&mut h);
        st.wrap.map(f32::to_bits).hash(&mut h);
        st.align.hash(&mut h);
        st.family.hash(&mut h);
        st.italic.hash(&mut h);
        st.truncate.map(f32::to_bits).hash(&mut h);
        let key = h.finish();
        if let Some((l, used, at)) = self.layouts.get_mut(&key) {
            (*used, *at) = (self.frame, self.time);
            return l.clone();
        }
        let l = Rc::new(self.shape_within(text, st));
        self.layouts.insert(key, (l.clone(), self.frame, self.time));
        l
    }

    /// Shapes `text`, and when it is wider than `st.truncate`, the longest
    /// start of it that fits with an ellipsis after it.
    fn shape_within(&mut self, text: &str, st: &TextStyle) -> TextLayout {
        let full = self.shape(text, st);
        let Some(max) = st.truncate else { return full };
        // A widget as wide as its text loses up to a pixel when its edges snap
        // to the pixel grid. Only whole text gets that pixel; what is cut
        // stays within the width.
        if full.size.x <= max + (1.0 / self.ppp).max(0.5) + 0.01 {
            return full;
        }
        // Cut between what reads as one letter, never inside an emoji or
        // between a letter and its accent.
        let ends: Vec<usize> = text.grapheme_indices(true).map(|(i, _)| i).skip(1).collect();
        let cut = |end: usize| format!("{}\u{2026}", text[..end].trim_end());
        let (mut low, mut high) = (0usize, ends.len());
        let mut best = None;
        while low < high {
            let mid = (low + high) / 2;
            let l = self.shape(&cut(ends[mid]), st);
            if l.size.x <= max {
                best = Some(l);
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        best.unwrap_or_else(|| self.shape("\u{2026}", st))
    }

    fn shape(&mut self, text: &str, st: &TextStyle) -> TextLayout {
        let ppp = self.ppp;
        let px = layout_px(st.size * ppp);
        let line_h = (px * 1.28).round();
        let named = st.family.filter(|name| self.has_family(name));
        let family = match &self.display {
            _ if named.is_some() => named.unwrap_or_default().to_string(),
            _ if st.mono => self.mono.clone(),
            // Apple switches to the display cut from 20 points up.
            Some(display) if st.size >= 20.0 => display.clone(),
            _ => self.sans.clone(),
        };
        let weight = self.weight_in(&family, st.weight.value());
        let attrs = Attrs::new().family(Family::Name(&family)).weight(CtWeight(weight));
        let attrs = if st.italic { attrs.style(cosmic_text::Style::Italic) } else { attrs };
        let align = match st.align {
            TextAlign::Left => None,
            TextAlign::Center => Some(CtAlign::Center),
            TextAlign::Right => Some(CtAlign::Right),
        };
        let emoji = text.graphemes(true).any(is_emoji).then(|| {
            let name = self.emoji.clone();
            let weight = self.weight_in(&name, st.weight.value());
            (name, weight)
        });
        let b = &mut self.buffer;
        b.set_metrics(Metrics::new(px, line_h));
        b.set_wrap(if st.wrap.is_some() { Wrap::WordOrGlyph } else { Wrap::None });
        b.set_size(st.wrap.map(|w| (w * ppp).max(0.0)), None);
        // Shaping tries the interface font first, and San Francisco has black
        // and white glyphs for some emoji, so those name the emoji font.
        if let Some((name, weight)) = emoji {
            let emoji = attrs.clone().family(Family::Name(&name)).weight(CtWeight(weight));
            let spans = text
                .graphemes(true)
                .map(|g| (g, if is_emoji(g) { emoji.clone() } else { attrs.clone() }));
            b.set_rich_text(spans, &attrs, Shaping::Advanced, align);
        } else {
            b.set_text(text, &attrs, Shaping::Advanced, align);
        }
        b.shape_until_scroll(&mut self.fonts, false);

        // Byte offset of each source line in the full text.
        let line_start = line_starts(text);
        let mut glyphs = Vec::new();
        let mut lines: Vec<Line> = Vec::new();
        let mut width = 0f32;
        let mut last_line = None;
        let mut baseline = None;
        for run in b.layout_runs() {
            last_line = Some(run.line_i);
            baseline.get_or_insert(run.line_y / ppp);
            let base = line_start.get(run.line_i).copied().unwrap_or(0);
            let mut stops: Vec<(usize, f32)> = Vec::with_capacity(run.glyphs.len() + 1);
            let (mut start, mut end) = (usize::MAX, 0);
            for g in run.glyphs {
                glyphs.push(Glyph {
                    pos: vec2(
                        (g.x + g.font_size * g.x_offset) / ppp,
                        (run.line_y + g.y - g.font_size * g.y_offset) / ppp,
                    ),
                    font: g.font_id,
                    glyph: g.glyph_id,
                    weight: g.font_weight,
                    flags: g.cache_key_flags,
                });
                stops.push((base + g.start, g.x / ppp));
                start = start.min(base + g.start);
                end = end.max(base + g.end);
            }
            let last_x = run.glyphs.last().map_or(0.0, |g| (g.x + g.w) / ppp);
            if start == usize::MAX {
                start = base;
                end = base;
            }
            stops.push((end, last_x));
            width = width.max(last_x - run.glyphs.first().map_or(0.0, |g| g.x / ppp).min(0.0));
            lines.push(Line { top: run.line_top / ppp, height: run.line_height / ppp, start, end, stops });
        }
        // cosmic-text lays out the empty line after a final newline itself;
        // add it only when it did not.
        if text.ends_with(['\n', '\r']) && last_line.is_none_or(|i| i + 1 < line_start.len()) {
            let top = lines.last().map_or(0.0, |l| l.top + l.height);
            lines.push(Line {
                top,
                height: line_h / ppp,
                start: text.len(),
                end: text.len(),
                stops: vec![(text.len(), 0.0)],
            });
        }
        if lines.is_empty() {
            lines.push(Line { top: 0.0, height: line_h / ppp, start: 0, end: 0, stops: vec![(0, 0.0)] });
        }
        if let (Some(w), true) = (st.wrap, st.align != TextAlign::Left) {
            width = w;
        }
        let height = lines.last().map_or(line_h / ppp, |l| l.top + l.height);
        // Only a layout without any run gets here; its baseline is a rough
        // place in the line, nothing is drawn on it.
        let baseline = baseline.unwrap_or(line_h / ppp * 0.8);
        TextLayout { size: vec2(width, height), font_size: px / ppp, baseline, glyphs, lines }
    }

    /// Rasterize (or fetch) a glyph drawn at pixel position `pos`. Returns the
    /// entry plus the integer pixel origin.
    pub(crate) fn glyph(&mut self, g: &Glyph, px: f32, pos: Vec2) -> Option<(AtlasEntry, Vec2)> {
        // The part of a pixel is applied to the outline, whose y axis points
        // up. Given with y down, text that sinks slowly would rise within each
        // pixel and jump back at the next one.
        let (key, x, up) = CacheKey::new(g.font, g.glyph, px, (pos.x, -pos.y), g.weight, g.flags);
        let k = Key::Glyph(key);
        let origin = vec2(x as f32, -up as f32);
        if let Some(e) = self.atlas.get(&k) {
            return e.map(|e| (e, origin));
        }
        let entry = self.swash.get_image_uncached(&mut self.fonts, key).and_then(|img| {
            let p = img.placement;
            if p.width == 0 || p.height == 0 {
                return None;
            }
            let color = matches!(img.content, SwashContent::Color);
            let data = match img.content {
                SwashContent::SubpixelMask => img.data.as_chunks::<4>().0.iter().map(|c| c[1]).collect(),
                _ => img.data,
            };
            self.insert(color, p.width, p.height, data, vec2(p.left as f32, -p.top as f32))
        });
        self.atlas.insert(k, entry);
        entry.map(|e| (e, origin))
    }

    /// A glyph at `px` pixels under a Gaussian blur of deviation `sigma`
    /// pixels. Its offset is from the pen position, which needs no whole pixel.
    /// Color glyphs have none.
    pub(crate) fn soft_glyph(&mut self, g: &Glyph, px: f32, sigma: f32) -> Option<AtlasEntry> {
        let (key, ..) = CacheKey::new(g.font, g.glyph, px, (0.0, 0.0), g.weight, g.flags);
        let steps = (sigma / SOFT_STEP).round().max(1.0) as u16;
        let k = Key::Soft(key, steps);
        if let Some(e) = self.atlas.get(&k) {
            return *e;
        }
        let entry = self.swash.get_image_uncached(&mut self.fonts, key).and_then(|img| {
            let p = img.placement;
            if p.width == 0 || p.height == 0 || matches!(img.content, SwashContent::Color) {
                return None;
            }
            let data: Vec<u8> = match img.content {
                SwashContent::SubpixelMask => img.data.as_chunks::<4>().0.iter().map(|c| c[1]).collect(),
                _ => img.data,
            };
            let (w, h) = (p.width as usize, p.height as usize);
            let (data, pad) = gaussian(&data, w, h, steps as f32 * SOFT_STEP);
            let (w, h) = (w + pad * 2, h + pad * 2);
            let offset = vec2(p.left as f32 - pad as f32, -p.top as f32 - pad as f32);
            self.insert(false, w as u32, h as u32, data, offset)
        });
        self.atlas.insert(k, entry);
        entry
    }

    /// Icon rasterized at `px` by `px` pixels.
    pub(crate) fn icon(&mut self, icon: Icon, px: u32, stroke: f32) -> Option<AtlasEntry> {
        let tenths = (stroke * 10.0).round().clamp(1.0, 200.0) as u16;
        let k = Key::Icon(icon, px, tenths);
        if let Some(e) = self.atlas.get(&k) {
            return *e;
        }
        let (data, w, h) = icon.rasterize(px, tenths as f32 / 10.0);
        let entry = self.insert(false, w, h, data, Vec2::ZERO);
        self.atlas.insert(k, entry);
        entry
    }

    fn insert(&mut self, color: bool, w: u32, h: u32, data: Vec<u8>, offset: Vec2) -> Option<AtlasEntry> {
        let mut place = if color { self.sprite_shelf.allocate(w, h) } else { self.shelf.allocate(w, h) };
        if place.is_none() && !color && self.atlas_size < MAX_ATLAS_SIZE {
            self.grow_atlas();
            place = self.shelf.allocate(w, h);
        }
        let side = if color { SPRITE_ATLAS_SIZE } else { self.atlas_size };
        let size = side as f32;
        let Some((x, y)) = place else {
            // Starting over makes room, except for a glyph larger than the
            // whole atlas, which would start it over in every frame.
            self.full |= w + 2 <= side && h + 2 <= side;
            return None;
        };
        // The empty pixel around it is written too. An atlas that starts over
        // still holds what it held before, which would show at the edges.
        let data = with_border(&data, w, h, if color { 4 } else { 1 });
        self.uploads.push(AtlasUpload { color, x: x - 1, y: y - 1, w: w + 2, h: h + 2, data });
        Some(AtlasEntry {
            uv: [x as f32 / size, y as f32 / size, (x + w) as f32 / size, (y + h) as f32 / size],
            offset,
            size: vec2(w as f32, h as f32),
            color,
        })
    }

    /// Doubles the glyph atlas instead of emptying it. Glyphs keep their
    /// pixels in the top left quarter; the renderer copies them over.
    fn grow_atlas(&mut self) {
        self.grown = true;
        self.atlas_size *= 2;
        self.shelf.size = self.atlas_size;
        for e in self.atlas.values_mut().flatten() {
            if !e.color {
                e.uv = e.uv.map(|v| v * 0.5);
            }
        }
    }

    /// The atlas grew during this frame.
    pub(crate) fn take_grown(&mut self) -> bool {
        std::mem::take(&mut self.grown)
    }

    /// Starts the atlas over in the next frame, for a renderer that has none
    /// of it.
    pub(crate) fn restart_atlas(&mut self) {
        self.full = true;
    }

    /// The atlas overflowed during this frame; it is rebuilt on the next one.
    pub(crate) fn needs_rebuild(&self) -> bool {
        self.full
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blurred_dot_is_a_smooth_round_hill() {
        let (out, pad) = gaussian(&[255; 9], 3, 3, 2.0);
        let side = 3 + pad * 2;
        assert_eq!((pad, out.len()), (6, side * side));
        let row = &out[side * (side / 2)..][..side];
        let middle = side / 2;
        // Down from the middle without ever rising again: no copies, no lines.
        assert!(row[middle..].windows(2).all(|pair| pair[0] >= pair[1]), "{row:?}");
        assert!(row[..=middle].windows(2).all(|pair| pair[0] <= pair[1]), "{row:?}");
        let column: Vec<u8> = (0..side).map(|y| out[y * side + middle]).collect();
        assert_eq!(row, column);
        let sum: u32 = out.iter().map(|&v| v as u32).sum();
        assert!((sum as f32 - 255.0 * 9.0).abs() < 60.0, "light lost: {sum}");
    }

    #[test]
    fn a_border_surrounds_the_picture() {
        assert_eq!(with_border(&[1, 2], 2, 1, 1), [0, 0, 0, 0, 0, 1, 2, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn a_missing_weight_keeps_the_family() {
        let mut t = TextEngine::new();
        for family in ["SF Pro Text", "SF Pro Display", "Segoe UI", "Noto Sans"] {
            if !t.has_family(family) {
                continue;
            }
            t.sans = family.into();
            for weight in [Weight::Regular, Weight::Medium, Weight::Semibold, Weight::Bold, Weight::Heavy] {
                let l = t.layout("Home", &TextStyle::new(15.0).weight(weight));
                let face = t.fonts.db().face(l.glyphs[0].font).expect("face");
                let name = &face.post_script_name;
                assert!(face.families.iter().any(|x| x.0 == family), "{family} {weight:?}: {name}");
            }
        }
    }

    #[test]
    fn bold_san_francisco_is_not_its_semibold() {
        let mut t = TextEngine::new();
        if !t.has_family("SF Pro Text") {
            return;
        }
        t.sans = "SF Pro Text".into();
        for (weight, name) in [(Weight::Semibold, "SFProText-Semibold"), (Weight::Bold, "SFProText-Bold")] {
            let l = t.layout("Home", &TextStyle::new(15.0).weight(weight));
            assert_eq!(t.fonts.db().face(l.glyphs[0].font).expect("face").post_script_name, name);
        }
    }

    #[test]
    fn emoji_come_from_the_family_chosen() {
        let mut t = TextEngine::new();
        for family in t.emoji_families() {
            t.emoji = family.clone();
            for weight in [Weight::Regular, Weight::Bold] {
                let l = t.layout("a \u{1F600}", &TextStyle::new(20.0).weight(weight));
                let last = l.glyphs.last().expect("glyph");
                let face = t.fonts.db().face(last.font).expect("face");
                assert!(face.families.iter().any(|x| x.0 == family), "{family} {}", face.post_script_name);
            }
        }
    }

    #[test]
    fn an_added_emoji_font_with_a_taken_name_can_still_be_chosen() {
        let mut t = TextEngine::new();
        let Some(taken) = t.emoji_families().into_iter().next() else { return };
        let source = t.fonts.db().faces().find(|f| f.families.iter().any(|x| x.0 == taken));
        let Some(fontdb::Source::File(path) | fontdb::Source::SharedFile(path, _)) =
            source.map(|f| f.source.clone())
        else {
            return;
        };
        let copy = std::env::temp_dir().join(format!("glass-emoji-{}.ttf", std::process::id()));
        std::fs::copy(path, &copy).expect("copy");
        t.add_font_file(&copy, None);
        let family = t.families_in(&copy).into_iter().next().expect("family");
        assert_ne!(family, taken);
        assert!(t.emoji_families().contains(&family), "{family}");
        t.emoji = family;
        let glyph = t.layout("\u{1F600}", &TextStyle::new(20.0)).glyphs[0].font;
        let drawn = t.fonts.db().face(glyph).expect("face").source.clone();
        assert!(matches!(drawn,
            fontdb::Source::File(file) | fontdb::Source::SharedFile(file, _) if file == copy));
        drop(t);
        let _ = std::fs::remove_file(copy);
    }

    #[test]
    fn emoji_families_are_known_by_name() {
        for name in ["Segoe UI Emoji", "Apple Color Emoji", "OpenMoji Color", "Blobmoji", "JoyPixels"] {
            assert!(is_emoji_family(name), "{name}");
        }
        assert!(!is_emoji_family(".Apple Color Emoji UI"));
        assert!(!is_emoji_family("Segoe UI"));
    }

    #[test]
    fn a_new_font_family_lays_text_out_again() {
        let mut t = TextEngine::new();
        let style = TextStyle::new(16.0);
        let before = t.layout("Hello glass", &style);
        t.sans = "a family that is not installed".into();
        let after = t.layout("Hello glass", &style);
        assert!(!Rc::ptr_eq(&before, &after));
    }

    #[test]
    fn a_label_in_a_box_of_its_own_size_is_whole_at_every_scale() {
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
            let mut t = TextEngine::new();
            t.begin_frame(scale, 0.0);
            let style = TextStyle::new(15.0);
            let label = t.layout("Passport", &style).size.x;
            for i in 0..40 {
                // The edges snap to whole pixels, as those of a widget do.
                let left = i as f32 * 0.17;
                let snap = |v: f32| (v * scale).round() / scale;
                let room = snap(left + label) - snap(left);
                assert_eq!(t.layout("Passport", &style.truncate(room)).size.x, label, "{scale} {left}");
            }
            // A pixel is all it gives.
            assert!(t.layout("Passport", &style.truncate(label - 3.0)).size.x < label);
        }
    }

    #[test]
    fn cut_text_stays_within_its_width() {
        let mut t = TextEngine::new();
        let style = TextStyle::new(15.0);
        let text = "A rather long line of text";
        let whole = t.layout(text, &style).size.x;
        // An ellipsis on its own may be wider than the narrowest ones, and
        // text that lacks a pixel or less stays whole. How wide the text is
        // depends on the fonts of the system.
        for width in 20..(whole - 2.0) as i32 {
            let width = width as f32;
            let size = t.layout(text, &style.truncate(width)).size.x;
            assert!(size <= width, "{size} in {width}");
        }
    }

    #[test]
    fn a_glyph_larger_than_the_atlas_does_not_start_it_over() {
        let mut t = TextEngine::new();
        t.begin_frame(1.0, 0.0);
        let side = SPRITE_ATLAS_SIZE;
        assert!(t.insert(true, side, side, vec![0; (side * side * 4) as usize], Vec2::ZERO).is_none());
        assert!(!t.full);
        // One that fits does, once the atlas has no room left.
        let half = side - 10;
        for _ in 0..2 {
            t.insert(true, half, half, Vec::new(), Vec2::ZERO);
        }
        assert!(t.full);
    }

    #[test]
    fn caret_and_hit_agree() {
        let mut t = TextEngine::new();
        let l = t.layout("Hello glass", &TextStyle::new(16.0));
        for i in 0..=11 {
            let (x, top, h) = l.caret(i);
            assert_eq!(l.hit(vec2(x, top + h * 0.5)), i);
        }
    }

    #[test]
    fn multi_line_offsets() {
        let mut t = TextEngine::new();
        let l = t.layout("ab\ncd", &TextStyle::new(16.0));
        assert_eq!(l.lines.len(), 2);
        assert_eq!(l.caret(3).1, l.lines[1].top);
        assert_eq!(l.hit(vec2(0.0, l.lines[1].top + 1.0)), 3);
    }

    #[test]
    fn caret_after_a_final_newline_sits_on_the_next_line() {
        let mut t = TextEngine::new();
        let l = t.layout("ab\n", &TextStyle::new(16.0));
        assert_eq!(l.lines.len(), 2);
        let typed = t.layout("ab\nc", &TextStyle::new(16.0));
        assert_eq!(l.caret(3).1, typed.caret(3).1);
        assert_eq!(l.size.y, typed.size.y);
    }

    #[test]
    fn layout_is_cached() {
        let mut t = TextEngine::new();
        let a = t.layout("same", &TextStyle::new(14.0));
        let b = t.layout("same", &TextStyle::new(14.0));
        assert!(Rc::ptr_eq(&a, &b));
    }
}
