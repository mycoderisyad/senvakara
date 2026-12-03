use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use senvakara_app::workflow::Category;
use senvakara_app::{catalog, Catalog};

use super::*;

const CATEGORIES: [Category; 11] = [
    Category::Host,
    Category::Security,
    Category::Networking,
    Category::Runtime,
    Category::Database,
    Category::App,
    Category::Deployment,
    Category::Integration,
    Category::Monitoring,
    Category::Automation,
    Category::Android,
];

fn app_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn module_with(id: &str, icon: Option<&str>) -> Manifest {
    let mut manifest = Catalog::bundled()
        .unwrap()
        .get(id)
        .unwrap()
        .manifest
        .clone();
    manifest.icon = icon.map(str::to_string);
    manifest
}

/// File stems of the `.svg` files in a folder under `ui/icons`.
fn svg_stems(folder: &str) -> BTreeSet<String> {
    let dir = app_dir().join("ui/icons").join(folder);
    // No brand glyph is bundled at the moment, so `brands` may not exist.
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return BTreeSet::new();
    };
    entries
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "svg"))
        .map(|path| path.file_stem().unwrap().to_string_lossy().into_owned())
        .collect()
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

/// Slugs of the `#### brand:<slug>` entries of a notices text.
fn noticed(text: &str) -> BTreeSet<String> {
    text.lines()
        .filter_map(|line| line.strip_prefix("#### brand:"))
        .map(|slug| slug.trim().to_string())
        .collect()
}

#[test]
fn a_brand_glyph_wins_then_the_own_icon_then_the_category() {
    static LISTED: &[Brand] = &[Brand {
        slug: "acme",
        product: "Acme",
        source: "",
        licence: "",
        guidelines: "",
        checked_on: "",
        svg: b"",
    }];
    let brand = module_with("app.forgejo", Some("brand:acme"));
    assert_eq!(resolve_in(&brand, LISTED), Glyph::Brand("acme"));
    // A brand that is not on the allowlist is not drawn: the category answers.
    assert_eq!(resolve_in(&brand, &[]), Glyph::Own("app"));
    assert_eq!(resolve(&brand), Glyph::Own("app"));
    let own = module_with("app.forgejo", Some("own:clock"));
    assert_eq!(resolve(&own), Glyph::Own("clock"));
    let missing = module_with("app.forgejo", Some("own:no-such-drawing"));
    assert_eq!(resolve(&missing), Glyph::Own("app"));
    let none = module_with("security.fail2ban", None);
    assert_eq!(resolve(&none), Glyph::Own("shield"));
}

#[test]
fn every_category_has_an_own_icon_to_fall_back_on() {
    for category in CATEGORIES {
        let name = category_icon(category);
        assert!(
            own(name).is_some(),
            "{} has no icon {name}",
            category.label()
        );
    }
    // The list above is the whole enum: a new category must be added there and in the match.
    let used: BTreeSet<_> = catalog().by_category().keys().copied().collect();
    assert!(used.iter().all(|c| CATEGORIES.contains(c)));
}

#[test]
fn every_icon_key_in_the_catalog_resolves_to_a_picture() {
    let mut keyed = 0;
    for module in catalog().by_category().into_values().flatten() {
        let id = &module.manifest.id;
        match module.manifest.icon_key() {
            Some(IconKey::Brand(slug)) => {
                keyed += 1;
                assert!(
                    BRANDS.iter().any(|b| b.slug == slug),
                    "{id}: brand:{slug} is not on the reviewed allowlist"
                );
            }
            Some(IconKey::Own(name)) => {
                keyed += 1;
                assert!(own(name).is_some(), "{id}: there is no own icon {name}");
            }
            None => assert_eq!(module.manifest.icon, None, "{id}: unreadable icon key"),
        }
    }
    assert!(keyed > 0, "no module names an icon");
}

#[test]
fn every_picture_decodes_and_is_loaded_once() {
    let all = BRANDS
        .iter()
        .map(|b| Glyph::Brand(b.slug))
        .chain(OWN.iter().map(|(name, _)| Glyph::Own(name)));
    for glyph in all {
        let size = image(glyph).size();
        assert!(
            size.width > 0 && size.height > 0,
            "{glyph:?} did not decode"
        );
    }
    let before = LOADED.with(|cache| cache.borrow().len());
    assert_eq!(before, BRANDS.len() + OWN.len());
    image(Glyph::Own("shield"));
    assert_eq!(LOADED.with(|cache| cache.borrow().len()), before);
}

#[test]
fn glyph_files_carry_no_colour_so_the_theme_can_tint_them() {
    for folder in ["own", "brands"] {
        for stem in svg_stems(folder) {
            let path = app_dir().join(format!("ui/icons/{folder}/{stem}.svg"));
            let text = read(&path);
            assert!(
                !text.contains("<style") && !text.contains("style="),
                "{stem}: styled"
            );
            for attribute in ["fill=\"", "stroke=\"", "stop-color=\"", "color=\""] {
                for part in text.split(attribute).skip(1) {
                    let value = part.split('"').next().unwrap();
                    assert!(
                        matches!(value, "none" | "currentColor"),
                        "{folder}/{stem}.svg: {attribute}{value}\""
                    );
                }
            }
        }
    }
}

#[test]
fn own_drawings_in_the_folder_are_all_in_the_table() {
    let in_table: BTreeSet<String> = OWN.iter().map(|(name, _)| name.to_string()).collect();
    for stem in svg_stems("own") {
        assert!(
            in_table.contains(&stem),
            "ui/icons/own/{stem}.svg is not in OWN"
        );
    }
}

#[test]
fn every_brand_glyph_file_has_a_row_and_a_notice_and_the_other_way_round() {
    let files = svg_stems("brands");
    let rows: BTreeSet<String> = BRANDS.iter().map(|b| b.slug.to_string()).collect();
    assert_eq!(files, rows, "ui/icons/brands/*.svg and BRANDS differ");
    let fragment = read(&app_dir().join("resources/BRAND_GLYPHS.md"));
    let shipped = read(&app_dir().join("resources/THIRD_PARTY_NOTICES.md"));
    assert_eq!(
        noticed(&fragment),
        rows,
        "BRAND_GLYPHS.md entries and BRANDS differ"
    );
    assert_eq!(
        noticed(&shipped),
        rows,
        "THIRD_PARTY_NOTICES.md is stale: run tools/licenses/gen-notices.mjs"
    );
    for brand in BRANDS {
        for url in [brand.source, brand.guidelines] {
            assert!(url.starts_with("https://"), "{}: {url}", brand.slug);
            assert!(
                fragment.contains(url),
                "{}: {url} is not in the notices",
                brand.slug
            );
        }
        assert!(!brand.licence.is_empty() && !brand.product.is_empty());
        let date: Vec<&str> = brand.checked_on.split('-').collect();
        assert!(
            matches!(date.as_slice(), [y, m, d] if y.len() == 4 && m.len() == 2 && d.len() == 2),
            "{}: checked_on {}",
            brand.slug,
            brand.checked_on
        );
    }
}

#[test]
fn the_candidates_table_bundles_exactly_the_brands_on_the_allowlist() {
    let fragment = read(&app_dir().join("resources/BRAND_GLYPHS.md"));
    let mut bundled = BTreeSet::new();
    let mut rows = 0;
    for line in fragment.lines().filter(|l| l.starts_with("| ")) {
        let cells: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
        if cells.len() != 8 || cells[0] == "slug" || cells[0].starts_with('-') {
            continue;
        }
        rows += 1;
        assert!(cells[6] == "bundle" || cells[6].starts_with("no"), "{line}");
        assert!(cells[7] == "2026-12-03", "{line}");
        if cells[6] == "bundle" {
            bundled.insert(cells[0].to_string());
        }
    }
    assert!(rows >= 10, "the candidates table lists only {rows} brands");
    let rows: BTreeSet<String> = BRANDS.iter().map(|b| b.slug.to_string()).collect();
    assert_eq!(bundled, rows);
}
