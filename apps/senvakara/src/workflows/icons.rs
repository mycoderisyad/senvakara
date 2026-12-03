//! Node icons (WF-PROD-32, ADR-039): the picture on a card, a palette row and an Outline row.
//!
//! A module's `icon` key picks it: a bundled brand glyph (`brand:<slug>`, only for brands on
//! [`BRANDS`], each reviewed one by one), else one of Senvakara's own drawings (`own:<name>`),
//! else the icon of the module's category. Every picture is a monochrome SVG that the views tint
//! from `Theme`, like every other icon. Pictures are loaded once and cached by key.

use std::cell::RefCell;
use std::collections::HashMap;

use senvakara_app::workflow::{Category, IconKey, Manifest};
use slint::Image;

/// A brand glyph that passed the review (ADR-039). A glyph file without a row here, or without
/// an entry in `resources/THIRD_PARTY_NOTICES.md`, fails a test.
// The review record (everything but `slug` and the file) is read by the tests and by people, not
// by the app, which only draws the glyph.
#[allow(dead_code)]
pub struct Brand {
    pub slug: &'static str,
    pub product: &'static str,
    /// Where the glyph was taken from.
    pub source: &'static str,
    /// Licence of that file.
    pub licence: &'static str,
    /// The brand's own page that says how its marks may be used.
    pub guidelines: &'static str,
    /// Day the licence and the guidelines were read (`YYYY-MM-DD`).
    pub checked_on: &'static str,
    svg: &'static [u8],
}

/// Brands whose licence and guidelines were checked and allow a small, monochrome, recoloured
/// glyph that identifies the brand's own product. Everything else uses an own icon.
pub const BRANDS: &[Brand] = &[];

/// Senvakara's own drawings, by the name after `own:`. Some are the app's interface icons.
const OWN: &[(&str, &[u8])] = &[
    ("app", include_bytes!("../../ui/icons/own/app.svg")),
    ("box", include_bytes!("../../ui/icons/own/box.svg")),
    ("clock", include_bytes!("../../ui/icons/own/clock.svg")),
    (
        "database",
        include_bytes!("../../ui/icons/own/database.svg"),
    ),
    (
        "firewall",
        include_bytes!("../../ui/icons/own/firewall.svg"),
    ),
    ("memory", include_bytes!("../../ui/icons/own/memory.svg")),
    ("network", include_bytes!("../../ui/icons/own/network.svg")),
    ("plug", include_bytes!("../../ui/icons/own/plug.svg")),
    ("pulse", include_bytes!("../../ui/icons/own/pulse.svg")),
    ("shield", include_bytes!("../../ui/icons/own/shield.svg")),
    ("update", include_bytes!("../../ui/icons/own/update.svg")),
    ("upload", include_bytes!("../../ui/icons/own/upload.svg")),
    (
        "certificate",
        include_bytes!("../../ui/icons/certificate.svg"),
    ),
    ("drive", include_bytes!("../../ui/icons/drive.svg")),
    ("folder", include_bytes!("../../ui/icons/folder.svg")),
    ("key", include_bytes!("../../ui/icons/key.svg")),
    ("lock", include_bytes!("../../ui/icons/lock.svg")),
    ("monitor", include_bytes!("../../ui/icons/monitor.svg")),
    ("phone", include_bytes!("../../ui/icons/phone.svg")),
    ("play", include_bytes!("../../ui/icons/play.svg")),
    ("server", include_bytes!("../../ui/icons/server.svg")),
    ("settings", include_bytes!("../../ui/icons/settings.svg")),
    ("terminal", include_bytes!("../../ui/icons/terminal.svg")),
    ("trash", include_bytes!("../../ui/icons/trash.svg")),
    ("user", include_bytes!("../../ui/icons/user.svg")),
    ("windows", include_bytes!("../../ui/icons/windows.svg")),
];

/// What a node shows: a bundled brand glyph (its slug) or an own drawing (its name).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Glyph {
    Brand(&'static str),
    Own(&'static str),
}

impl Glyph {
    fn svg(self) -> &'static [u8] {
        match self {
            Self::Brand(slug) => BRANDS.iter().find(|b| b.slug == slug).map(|b| b.svg),
            Self::Own(name) => OWN.iter().find(|(n, _)| *n == name).map(|(_, svg)| *svg),
        }
        .unwrap_or_default()
    }
}

/// The own drawing a category falls back to.
pub fn category_icon(category: Category) -> &'static str {
    match category {
        Category::Host => "server",
        Category::Security => "shield",
        Category::Networking => "network",
        Category::Runtime => "box",
        Category::Database => "database",
        Category::App => "app",
        Category::Deployment => "upload",
        Category::Integration => "plug",
        Category::Monitoring => "pulse",
        Category::Automation => "terminal",
        Category::Android => "phone",
    }
}

fn own(name: &str) -> Option<Glyph> {
    OWN.iter()
        .find(|(n, _)| *n == name)
        .map(|(n, _)| Glyph::Own(n))
}

/// The picture of a module: its bundled brand glyph, else its own drawing, else its category's.
/// A `brand:` key that is not on [`BRANDS`] counts as no key.
pub fn resolve(manifest: &Manifest) -> Glyph {
    resolve_in(manifest, BRANDS)
}

/// [`resolve`] against a given allowlist, so a test can name a brand while [`BRANDS`] is empty.
fn resolve_in(manifest: &Manifest, brands: &'static [Brand]) -> Glyph {
    let named = match manifest.icon_key() {
        Some(IconKey::Brand(slug)) => brands
            .iter()
            .find(|b| b.slug == slug)
            .map(|b| Glyph::Brand(b.slug)),
        Some(IconKey::Own(name)) => own(name),
        None => None,
    };
    named.unwrap_or(Glyph::Own(category_icon(manifest.category)))
}

thread_local! {
    static LOADED: RefCell<HashMap<Glyph, Image>> = RefCell::new(HashMap::new());
}

/// The glyph as an image. It is decoded the first time and shared after that, so a refresh of
/// the canvas or the palette does not decode again. Slint images are not `Send`: UI thread only.
pub fn image(glyph: Glyph) -> Image {
    LOADED.with(|cache| {
        cache
            .borrow_mut()
            .entry(glyph)
            .or_insert_with(|| Image::load_from_svg_data(glyph.svg()).unwrap_or_default())
            .clone()
    })
}

#[cfg(test)]
mod tests;
