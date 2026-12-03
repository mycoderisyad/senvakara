//! The optional `icon` key of a manifest (WF-PROD-32, ADR-039): which picture a node shows. The
//! engine only checks the shape of the key; the app owns the pictures and resolves the key.

use super::Manifest;

/// Longest name or slug an icon key may hold.
const MAX_NAME: usize = 32;

/// What an `icon` key points at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconKey<'a> {
    /// `brand:<slug>`: a monochrome brand glyph from the reviewed allowlist.
    Brand(&'a str),
    /// `own:<name>`: one of Senvakara's own drawings.
    Own(&'a str),
}

impl<'a> IconKey<'a> {
    /// `brand:forgejo` or `own:shield`; the part after the colon is lowercase `[a-z0-9-]`.
    pub fn parse(key: &'a str) -> Option<Self> {
        let (kind, name) = key.split_once(':')?;
        let ok = !name.is_empty()
            && name.len() <= MAX_NAME
            && name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        match (ok, kind) {
            (true, "brand") => Some(Self::Brand(name)),
            (true, "own") => Some(Self::Own(name)),
            _ => None,
        }
    }
}

impl Manifest {
    /// The parsed `icon`, if the manifest names one. A catalog manifest always parses.
    pub fn icon_key(&self) -> Option<IconKey<'_>> {
        self.icon.as_deref().and_then(IconKey::parse)
    }
}

/// A manifest `icon`, when present, must be `brand:<slug>` or `own:<name>`.
pub(super) fn check(m: &Manifest) -> Result<(), String> {
    match &m.icon {
        Some(key) if IconKey::parse(key).is_none() => Err(format!(
            "module {}: icon `{key}` must be `brand:<slug>` or `own:<name>` in lowercase letters, digits and `-`",
            m.id
        )),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_brand_or_own_with_a_lowercase_name() {
        assert_eq!(
            IconKey::parse("brand:forgejo"),
            Some(IconKey::Brand("forgejo"))
        );
        assert_eq!(IconKey::parse("own:ssh-key"), Some(IconKey::Own("ssh-key")));
        for bad in [
            "",
            "own",
            "own:",
            "forgejo",
            "Own:shield",
            "own:Shield",
            "own:a b",
            "own:a_b",
            "own:a/b",
            "brand:",
            "logo:docker",
            "own:shield:x",
            "own:é",
        ] {
            assert_eq!(IconKey::parse(bad), None, "{bad:?}");
        }
        assert_eq!(IconKey::parse(&format!("own:{}", "a".repeat(33))), None);
    }

    #[test]
    fn a_manifest_with_a_bad_icon_is_refused_by_name() {
        let catalog = crate::Catalog::bundled().unwrap();
        let mut m = catalog.get("host.this_pc").unwrap().manifest.clone();
        m.icon = Some("Own:Windows".into());
        let error = check(&m).unwrap_err();
        assert!(error.contains("host.this_pc"), "{error}");
        m.icon = Some("own:windows".into());
        assert!(check(&m).is_ok());
        m.icon = None;
        assert!(check(&m).is_ok());
    }
}
