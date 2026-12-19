//! Android system font fallback loader for Slint / Fontique 0.12.
//!
//! Fontique 0.12's Android backend scans `/system/fonts/` (so `NotoSansCJK-Regular.ttc` and OEM
//! CJK fonts are already indexed), but its `fonts.xml` parser ignores every `<font>` element
//! without a `postScriptName` attribute, never reads Android 15+/17's `font_fallback.xml`, and
//! maps `zh-Hans` to `Hans` instead of `Hani`. This module parses Android's font fallback XML
//! files directly and populates Fontique's shared fallback map per ISO 15924 script.

#[cfg(target_os = "android")]
use std::collections::{HashMap, HashSet};
#[cfg(target_os = "android")]
use std::path::{Path, PathBuf};

/// A single `<font>` entry inside an Android `<family lang="...">` fallback element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AndroidFallbackFont {
    pub file_name: String,
    pub index: u32,
    pub weight: u16,
    pub is_italic: bool,
}

/// A parsed `<family lang="...">` fallback declaration from Android's `fonts.xml` or
/// `font_fallback.xml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AndroidFallbackFamily {
    pub langs: Vec<String>,
    pub fonts: Vec<AndroidFallbackFont>,
}

impl AndroidFallbackFamily {
    /// Returns the preferred primary font for this fallback family (Regular weight 400 + normal
    /// style preferred).
    #[cfg(test)]
    pub(crate) fn primary_font(&self) -> Option<&AndroidFallbackFont> {
        self.fonts.first()
    }
}

/// Parses Android's `/system/etc/fonts.xml` or Android 15+/17 `/system/etc/font_fallback.xml`
/// into ordered fallback families.
///
/// Named families (`<family name="...">` / `customizationType="new-named-family"` without `lang`),
/// `<alias>` elements, and serif/monospace-only `fallbackFor` fonts are skipped cleanly.
pub(crate) fn parse_android_font_fallback_xml(xml: &str) -> Vec<AndroidFallbackFamily> {
    let bytes = xml.as_bytes();
    let mut cursor = 0;
    let mut families = Vec::new();

    while let Some(rel_lt) = xml[cursor..].find('<') {
        let tag_start = cursor + rel_lt;
        if let Some(next) = skip_xml_special(xml, tag_start) {
            cursor = next;
            continue;
        }
        if bytes.get(tag_start + 1) == Some(&b'/') {
            cursor = find_tag_end(xml, tag_start + 2).map_or(xml.len(), |end| end + 1);
            continue;
        }
        let Some(tag_end) = find_tag_end(xml, tag_start + 1) else {
            break;
        };
        let (tag_name, attrs, self_closing) = split_open_tag(&xml[tag_start + 1..tag_end]);
        cursor = tag_end + 1;

        if self_closing || !tag_name.eq_ignore_ascii_case("family") {
            continue;
        }

        let family_fallback_for = find_attr(attrs, "fallbackFor");
        let allowed_family_fallback = family_fallback_for
            .map(|v| v.eq_ignore_ascii_case("sans-serif"))
            .unwrap_or(true);
        let langs: Vec<String> = find_attr(attrs, "lang")
            .map(|raw| {
                raw.split(|c: char| c == ',' || c.is_ascii_whitespace())
                    .filter(|token| !token.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();

        let (fonts, next_cursor) =
            parse_family_fonts(xml, cursor, allowed_family_fallback && !langs.is_empty());
        cursor = next_cursor;

        if !langs.is_empty() && !fonts.is_empty() {
            families.push(AndroidFallbackFamily { langs, fonts });
        }
    }

    families
}

fn parse_family_fonts(
    xml: &str,
    mut cursor: usize,
    collect_fonts: bool,
) -> (Vec<AndroidFallbackFont>, usize) {
    let bytes = xml.as_bytes();
    let mut fonts = Vec::new();
    let mut family_depth: usize = 1;

    while let Some(rel_lt) = xml[cursor..].find('<') {
        let tag_start = cursor + rel_lt;
        if let Some(next) = skip_xml_special(xml, tag_start) {
            cursor = next;
            continue;
        }
        if bytes.get(tag_start + 1) == Some(&b'/') {
            let Some(tag_end) = find_tag_end(xml, tag_start + 2) else {
                return (finalize_family_fonts(fonts), xml.len());
            };
            let close_name = xml[tag_start + 2..tag_end].trim();
            cursor = tag_end + 1;
            if close_name.eq_ignore_ascii_case("family") {
                family_depth -= 1;
                if family_depth == 0 {
                    break;
                }
            }
            continue;
        }

        let Some(tag_end) = find_tag_end(xml, tag_start + 1) else {
            return (finalize_family_fonts(fonts), xml.len());
        };
        let (tag_name, attrs, self_closing) = split_open_tag(&xml[tag_start + 1..tag_end]);
        cursor = tag_end + 1;

        if tag_name.eq_ignore_ascii_case("family") {
            if !self_closing {
                family_depth += 1;
            }
            continue;
        }

        if !tag_name.eq_ignore_ascii_case("font") || self_closing {
            continue;
        }

        let (text, next_cursor) = read_font_element_text(xml, cursor);
        cursor = next_cursor;

        if !collect_fonts || text.is_empty() {
            continue;
        }

        if let Some(fallback_for) = find_attr(attrs, "fallbackFor") {
            if !fallback_for.eq_ignore_ascii_case("sans-serif") {
                continue;
            }
        }

        let index = find_attr(attrs, "index")
            .and_then(|v| v.trim().parse::<u32>().ok())
            .unwrap_or(0);
        let weight = find_attr(attrs, "weight")
            .and_then(|v| v.trim().parse::<u16>().ok())
            .unwrap_or(400);
        let is_italic = find_attr(attrs, "style")
            .map(|v| {
                let s = v.trim();
                s.eq_ignore_ascii_case("italic") || s.eq_ignore_ascii_case("oblique")
            })
            .unwrap_or(false);

        fonts.push(AndroidFallbackFont {
            file_name: text,
            index,
            weight,
            is_italic,
        });
    }

    (finalize_family_fonts(fonts), cursor)
}

fn finalize_family_fonts(mut fonts: Vec<AndroidFallbackFont>) -> Vec<AndroidFallbackFont> {
    // Prefer Regular (weight 400) + normal style while keeping XML declaration order on ties.
    fonts.sort_by_key(|f| (f.is_italic, f.weight.abs_diff(400)));
    let mut deduped: Vec<AndroidFallbackFont> = Vec::with_capacity(fonts.len());
    for font in fonts {
        let duplicate = deduped.iter().any(|existing| {
            existing.index == font.index && existing.file_name.eq_ignore_ascii_case(&font.file_name)
        });
        if !duplicate {
            deduped.push(font);
        }
    }
    deduped
}

/// Extracts the direct text content of a `<font>...</font>` element while ignoring nested child
/// elements (such as Android variable-font `<axis tag="wght" stylevalue="400" />`) and comments.
fn read_font_element_text(xml: &str, mut cursor: usize) -> (String, usize) {
    let bytes = xml.as_bytes();
    let mut text = String::new();

    while cursor < xml.len() {
        let Some(rel_lt) = xml[cursor..].find('<') else {
            text.push_str(&xml[cursor..]);
            return (text.trim().to_string(), xml.len());
        };
        if rel_lt > 0 {
            text.push_str(&xml[cursor..cursor + rel_lt]);
        }
        let tag_start = cursor + rel_lt;
        if let Some(next) = skip_xml_special(xml, tag_start) {
            cursor = next;
            continue;
        }
        if bytes.get(tag_start + 1) == Some(&b'/') {
            let Some(tag_end) = find_tag_end(xml, tag_start + 2) else {
                return (text.trim().to_string(), xml.len());
            };
            let close_name = xml[tag_start + 2..tag_end].trim();
            cursor = tag_end + 1;
            if close_name.eq_ignore_ascii_case("font") {
                return (text.trim().to_string(), cursor);
            }
            continue;
        }
        // Skip nested element opening/self-closing tag (e.g. `<axis ... />`).
        let Some(tag_end) = find_tag_end(xml, tag_start + 1) else {
            return (text.trim().to_string(), xml.len());
        };
        cursor = tag_end + 1;
    }

    (text.trim().to_string(), cursor)
}

/// Skips XML comments (`<!-- ... -->`), CDATA (`<![CDATA[ ... ]]>`), processing instructions
/// (`<? ... ?>`), and declarations (`<! ... >`).
fn skip_xml_special(xml: &str, tag_start: usize) -> Option<usize> {
    let rest = &xml[tag_start..];
    if let Some(after_open) = rest.strip_prefix("<!--") {
        let next = after_open
            .find("-->")
            .map_or(xml.len(), |idx| tag_start + 4 + idx + 3);
        return Some(next);
    }
    if let Some(after_open) = rest.strip_prefix("<![CDATA[") {
        let next = after_open
            .find("]]>")
            .map_or(xml.len(), |idx| tag_start + 9 + idx + 3);
        return Some(next);
    }
    if let Some(after_open) = rest.strip_prefix("<?") {
        let next = after_open
            .find("?>")
            .map_or(xml.len(), |idx| tag_start + 2 + idx + 2);
        return Some(next);
    }
    if rest.starts_with("<!") {
        let next = find_tag_end(xml, tag_start + 2).map_or(xml.len(), |end| end + 1);
        return Some(next);
    }
    None
}

/// Finds the closing `>` of a tag while ignoring `>` inside single- or double-quoted attributes.
fn find_tag_end(xml: &str, start: usize) -> Option<usize> {
    let bytes = xml.as_bytes();
    let mut i = start;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(i),
            None => {}
        }
        i += 1;
    }
    None
}

fn split_open_tag(inner: &str) -> (&str, &str, bool) {
    let trimmed = inner.trim();
    let (body, self_closing) = match trimmed.strip_suffix('/') {
        Some(prefix) => (prefix.trim_end(), true),
        None => (trimmed, false),
    };
    match body.find(|c: char| c.is_ascii_whitespace()) {
        Some(idx) => (&body[..idx], &body[idx..], self_closing),
        None => (body, "", self_closing),
    }
}

fn find_attr<'a>(attrs: &'a str, target_name: &str) -> Option<&'a str> {
    let bytes = attrs.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let name_start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' {
            i += 1;
        }
        let name = &attrs[name_start..i];

        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if bytes.get(i) != Some(&b'=') {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let Some(&quote) = bytes.get(i) else {
            break;
        };
        if quote != b'"' && quote != b'\'' {
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            continue;
        }
        i += 1;
        let val_start = i;
        while i < bytes.len() && bytes[i] != quote {
            i += 1;
        }
        let value = &attrs[val_start..i];
        if i < bytes.len() {
            i += 1;
        }
        if name.eq_ignore_ascii_case(target_name) {
            return Some(value);
        }
    }
    None
}

fn normalize_iso15924_script(subtag: &str) -> Option<[u8; 4]> {
    let b = subtag.as_bytes();
    if b.len() != 4 || !b.iter().all(u8::is_ascii_alphabetic) {
        return None;
    }
    Some([
        b[0].to_ascii_uppercase(),
        b[1].to_ascii_lowercase(),
        b[2].to_ascii_lowercase(),
        b[3].to_ascii_lowercase(),
    ])
}

fn expand_script_tag(tag: [u8; 4]) -> Vec<[u8; 4]> {
    match &tag {
        b"Hans" | b"Hant" => vec![*b"Hani"],
        b"Bopo" => vec![*b"Bopo", *b"Hani"],
        b"Jpan" => vec![*b"Hira", *b"Kana", *b"Hani"],
        b"Kore" => vec![*b"Hang", *b"Hani"],
        _ => vec![tag],
    }
}

/// Maps an Android BCP-47 `lang` attribute token to the ISO 15924 4-byte script tags that
/// Fontique/Parley query during text shaping.
pub(crate) fn scripts_for_android_lang(lang_tag: &str) -> Vec<[u8; 4]> {
    let subtags: Vec<&str> = lang_tag
        .trim()
        .split(['-', '_'])
        .filter(|s| !s.is_empty())
        .collect();
    let Some(&primary) = subtags.first() else {
        return Vec::new();
    };

    if primary.eq_ignore_ascii_case("zh") {
        if subtags
            .iter()
            .skip(1)
            .any(|s| s.eq_ignore_ascii_case("bopo"))
        {
            return vec![*b"Bopo", *b"Hani"];
        }
        return vec![*b"Hani"];
    }
    if primary.eq_ignore_ascii_case("ja") {
        return vec![*b"Hira", *b"Kana", *b"Hani"];
    }
    if primary.eq_ignore_ascii_case("ko") {
        return vec![*b"Hang", *b"Hani"];
    }
    if primary.eq_ignore_ascii_case("und") {
        return subtags
            .get(1)
            .and_then(|s| normalize_iso15924_script(s))
            .map(expand_script_tag)
            .unwrap_or_default();
    }

    if let Some(script) = subtags.get(1).and_then(|s| normalize_iso15924_script(s)) {
        return expand_script_tag(script);
    }

    let primary_lower = primary.to_ascii_lowercase();
    match primary_lower.as_str() {
        "ar" | "fa" | "ur" | "ps" | "ug" | "sd" | "ks" => vec![*b"Arab"],
        "he" | "iw" | "yi" => vec![*b"Hebr"],
        "th" => vec![*b"Thai"],
        "ru" | "uk" | "bg" | "sr" | "be" | "mk" | "kk" | "ky" => vec![*b"Cyrl"],
        "el" => vec![*b"Grek"],
        "hi" | "mr" | "ne" | "sa" => vec![*b"Deva"],
        "bn" | "as" => vec![*b"Beng"],
        "ta" => vec![*b"Taml"],
        "te" => vec![*b"Telu"],
        "kn" => vec![*b"Knda"],
        "ml" => vec![*b"Mlym"],
        "gu" => vec![*b"Gujr"],
        "pa" => vec![*b"Guru"],
        "or" => vec![*b"Orya"],
        "si" => vec![*b"Sinh"],
        "my" => vec![*b"Mymr"],
        "km" => vec![*b"Khmr"],
        "lo" => vec![*b"Laoo"],
        "hy" => vec![*b"Armn"],
        "ka" => vec![*b"Geor"],
        "am" | "ti" => vec![*b"Ethi"],
        "bo" | "dz" => vec![*b"Tibt"],
        "vi" => vec![*b"Latn"],
        _ => Vec::new(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HanVariant {
    Hans,
    Hant { hk_mo: bool },
    Ja,
    Ko,
    Other,
}

fn classify_han_variant(tag: &str) -> HanVariant {
    let subtags: Vec<&str> = tag
        .trim()
        .split(['-', '_'])
        .filter(|s| !s.is_empty())
        .collect();
    let Some(&primary) = subtags.first() else {
        return HanVariant::Other;
    };

    if primary.eq_ignore_ascii_case("ja") {
        return HanVariant::Ja;
    }
    if primary.eq_ignore_ascii_case("ko") {
        return HanVariant::Ko;
    }
    if primary.eq_ignore_ascii_case("zh") {
        let is_hk_mo = subtags
            .iter()
            .skip(1)
            .any(|s| s.eq_ignore_ascii_case("hk") || s.eq_ignore_ascii_case("mo"));
        let is_hant = is_hk_mo
            || subtags.iter().skip(1).any(|s| {
                s.eq_ignore_ascii_case("hant")
                    || s.eq_ignore_ascii_case("tw")
                    || s.eq_ignore_ascii_case("bopo")
            });
        return if is_hant {
            HanVariant::Hant { hk_mo: is_hk_mo }
        } else {
            HanVariant::Hans
        };
    }
    if primary.eq_ignore_ascii_case("und") {
        if let Some(&sub) = subtags.get(1) {
            if sub.eq_ignore_ascii_case("hans") {
                return HanVariant::Hans;
            }
            if sub.eq_ignore_ascii_case("hant") || sub.eq_ignore_ascii_case("bopo") {
                return HanVariant::Hant { hk_mo: false };
            }
            if sub.eq_ignore_ascii_case("jpan") {
                return HanVariant::Ja;
            }
            if sub.eq_ignore_ascii_case("kore") {
                return HanVariant::Ko;
            }
        }
    }
    HanVariant::Other
}

/// Returns the sort priority (smaller = higher priority) for a `Hani` fallback family matching
/// `family_lang`, ordered according to the user's Android `locale_tag`.
pub(crate) fn locale_han_priority(locale_tag: &str, family_lang: &str) -> u8 {
    let user = classify_han_variant(locale_tag);
    let fam = classify_han_variant(family_lang);

    match user {
        HanVariant::Hant { hk_mo: user_hk } => match fam {
            HanVariant::Hant { hk_mo } if hk_mo == user_hk => 0,
            HanVariant::Hant { .. } => 1,
            HanVariant::Hans => 2,
            HanVariant::Ja => 3,
            HanVariant::Ko => 4,
            HanVariant::Other => 5,
        },
        HanVariant::Ja => match fam {
            HanVariant::Ja => 0,
            HanVariant::Hans => 1,
            HanVariant::Hant { .. } => 2,
            HanVariant::Ko => 3,
            HanVariant::Other => 4,
        },
        HanVariant::Ko => match fam {
            HanVariant::Ko => 0,
            HanVariant::Hans => 1,
            HanVariant::Hant { .. } => 2,
            HanVariant::Ja => 3,
            HanVariant::Other => 4,
        },
        HanVariant::Hans | HanVariant::Other => match fam {
            HanVariant::Hans => 0,
            HanVariant::Hant { hk_mo: false } => 1,
            HanVariant::Hant { hk_mo: true } => 2,
            HanVariant::Ja => 3,
            HanVariant::Ko => 4,
            HanVariant::Other => 5,
        },
    }
}

#[cfg(target_os = "android")]
const EXTRA_OEM_FONT_DIRS: &[&str] = &["/product/fonts", "/system_ext/fonts", "/vendor/fonts"];

#[cfg(target_os = "android")]
struct CollectionFileIndex {
    by_file_and_index: HashMap<(String, u32), slint::fontique_012::fontique::FamilyId>,
    by_file: HashMap<String, slint::fontique_012::fontique::FamilyId>,
}

#[cfg(target_os = "android")]
fn build_collection_file_index(
    collection: &mut slint::fontique_012::fontique::Collection,
) -> CollectionFileIndex {
    use slint::fontique_012::fontique;

    let mut by_file_and_index = HashMap::new();
    let mut by_file = HashMap::new();
    let family_ids: Vec<fontique::FamilyId> = collection.family_ids().collect();

    for family_id in family_ids {
        let Some(family) = collection.family(family_id) else {
            continue;
        };
        for font in family.fonts() {
            if let fontique::SourceKind::Path(path) = font.source().kind() {
                if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                    let key = name.to_ascii_lowercase();
                    by_file_and_index
                        .entry((key.clone(), font.index()))
                        .or_insert(family_id);
                    by_file.entry(key).or_insert(family_id);
                }
            }
        }
    }

    CollectionFileIndex {
        by_file_and_index,
        by_file,
    }
}

#[cfg(target_os = "android")]
fn font_file_basename_lower(file_name: &str) -> String {
    Path::new(file_name)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(file_name)
        .to_ascii_lowercase()
}

#[cfg(target_os = "android")]
fn resolve_family_ids(
    family: &AndroidFallbackFamily,
    index: &CollectionFileIndex,
) -> Vec<slint::fontique_012::fontique::FamilyId> {
    let mut ids = Vec::new();
    for font in &family.fonts {
        let key = font_file_basename_lower(&font.file_name);
        let found = index
            .by_file_and_index
            .get(&(key.clone(), font.index))
            .or_else(|| index.by_file.get(&key))
            .copied();
        if let Some(id) = found {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}

#[cfg(target_os = "android")]
const MAX_FONT_FILE_BYTES: u64 = 64 * 1024 * 1024;

#[cfg(target_os = "android")]
const MAX_OEM_FALLBACK_FILES: usize = 64;

#[cfg(target_os = "android")]
fn is_bounded_font_file(path: &Path) -> bool {
    let valid_ext = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("ttf")
                || ext.eq_ignore_ascii_case("otf")
                || ext.eq_ignore_ascii_case("ttc")
                || ext.eq_ignore_ascii_case("otc")
        });
    valid_ext
        && path
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= MAX_FONT_FILE_BYTES)
}

#[cfg(target_os = "android")]
fn safety_net_hani_names(locale_tag: &str) -> [&'static str; 11] {
    let cjk = match classify_han_variant(locale_tag) {
        HanVariant::Hant { hk_mo: true } => [
            "Noto Sans CJK HK",
            "Noto Sans CJK TC",
            "Noto Sans CJK SC",
            "Noto Sans CJK JP",
            "Noto Sans CJK KR",
        ],
        HanVariant::Hant { hk_mo: false } => [
            "Noto Sans CJK TC",
            "Noto Sans CJK HK",
            "Noto Sans CJK SC",
            "Noto Sans CJK JP",
            "Noto Sans CJK KR",
        ],
        HanVariant::Ja => [
            "Noto Sans CJK JP",
            "Noto Sans CJK SC",
            "Noto Sans CJK TC",
            "Noto Sans CJK HK",
            "Noto Sans CJK KR",
        ],
        HanVariant::Ko => [
            "Noto Sans CJK KR",
            "Noto Sans CJK SC",
            "Noto Sans CJK TC",
            "Noto Sans CJK HK",
            "Noto Sans CJK JP",
        ],
        HanVariant::Hans | HanVariant::Other => [
            "Noto Sans CJK SC",
            "Noto Sans CJK TC",
            "Noto Sans CJK HK",
            "Noto Sans CJK JP",
            "Noto Sans CJK KR",
        ],
    };
    [
        cjk[0],
        cjk[1],
        cjk[2],
        cjk[3],
        cjk[4],
        "MiSans",
        "HarmonyOS Sans SC",
        "OPPO Sans",
        "OPlusSans",
        "SysSans",
        "Droid Sans Fallback",
    ]
}

/// Registers Android's system fallback fonts into Slint's shared Fontique 0.12 collection.
///
/// Must be called after `slint::android::init*` and before creating the first Slint component.
#[cfg(target_os = "android")]
pub fn register_android_system_font_fallbacks(locale_tag: &str) {
    use slint::fontique_012::fontique;

    let mut collection = slint::fontique_012::shared_collection();
    let mut file_index = build_collection_file_index(&mut collection);

    let android_root = std::env::var("ANDROID_ROOT").unwrap_or_else(|_| "/system".to_string());
    let root_path = Path::new(&android_root);
    let xml_paths = [
        root_path.join("etc/font_fallback.xml"),
        root_path.join("etc/fonts.xml"),
    ];

    let mut parsed_families = Vec::new();
    for xml_path in &xml_paths {
        if let Ok(xml) = std::fs::read_to_string(xml_path) {
            parsed_families.extend(parse_android_font_fallback_xml(&xml));
        }
    }

    // Only touch filesystem font paths when an XML-referenced font file is absent from the
    // `/system/fonts` scan already performed by Fontique (e.g. OEM partition fonts or fonts
    // without an OpenType PostScript name table entry).
    let system_fonts_dir = root_path.join("fonts");
    let mut missing_paths: Vec<PathBuf> = Vec::new();
    let mut seen_missing: HashSet<PathBuf> = HashSet::new();
    for family in &parsed_families {
        for font in &family.fonts {
            let key = font_file_basename_lower(&font.file_name);
            if file_index
                .by_file_and_index
                .contains_key(&(key, font.index))
            {
                continue;
            }
            let Some(clean_name) = Path::new(&font.file_name).file_name() else {
                continue;
            };
            for dir in std::iter::once(system_fonts_dir.as_path())
                .chain(EXTRA_OEM_FONT_DIRS.iter().map(Path::new))
            {
                let candidate = dir.join(clean_name);
                if candidate
                    .metadata()
                    .is_ok_and(|m| m.is_file() && m.len() <= MAX_FONT_FILE_BYTES)
                {
                    if seen_missing.insert(candidate.clone()) {
                        missing_paths.push(candidate);
                    }
                    break;
                }
            }
        }
    }
    if !missing_paths.is_empty() {
        collection.load_fonts_from_paths(&missing_paths);
        file_index = build_collection_file_index(&mut collection);
    }

    let mut script_candidates: HashMap<[u8; 4], Vec<(u8, usize, fontique::FamilyId)>> =
        HashMap::new();

    for (doc_order, family) in parsed_families.iter().enumerate() {
        let resolved = resolve_family_ids(family, &file_index);
        if resolved.is_empty() {
            continue;
        }
        for lang in &family.langs {
            for script in scripts_for_android_lang(lang) {
                let prio = if script == *b"Hani" {
                    locale_han_priority(locale_tag, lang)
                } else {
                    0
                };
                let entry = script_candidates.entry(script).or_default();
                for &family_id in &resolved {
                    entry.push((prio, doc_order, family_id));
                }
            }
        }
    }

    let mut script_fallbacks: HashMap<[u8; 4], Vec<fontique::FamilyId>> = HashMap::new();
    for (script, mut candidates) in script_candidates {
        candidates.sort_by_key(|&(prio, doc_order, _)| (prio, doc_order));
        let mut deduped = Vec::new();
        for (_, _, id) in candidates {
            if !deduped.contains(&id) {
                deduped.push(id);
            }
        }
        if !deduped.is_empty() {
            script_fallbacks.insert(script, deduped);
        }
    }

    // Last-resort scan of top-level OEM font files only if no pure CJK/Han family was resolved
    // via XML or well-known CJK family names yet (bounded count + file size to avoid cold-start bloat).
    let hani_names = safety_net_hani_names(locale_tag);
    let has_hani = script_fallbacks.get(b"Hani").is_some_and(|v| !v.is_empty())
        || hani_names
            .iter()
            .any(|name| collection.family_id(name).is_some());
    if !has_hani {
        let mut oem_files: Vec<PathBuf> = Vec::new();
        for dir in EXTRA_OEM_FONT_DIRS.iter().map(Path::new) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if is_bounded_font_file(&path) && seen_missing.insert(path.clone()) {
                    oem_files.push(path);
                    if oem_files.len() >= MAX_OEM_FALLBACK_FILES {
                        break;
                    }
                }
            }
            if oem_files.len() >= MAX_OEM_FALLBACK_FILES {
                break;
            }
        }
        if !oem_files.is_empty() {
            collection.load_fonts_from_paths(&oem_files);
        }
    }

    // Safety net: append any well-known CJK / symbols / emoji families present in the collection.
    let safety_nets: &[([u8; 4], &[&str])] = &[
        (*b"Hani", &hani_names),
        (
            *b"Hang",
            &[
                "Noto Sans CJK KR",
                "Noto Sans CJK JP",
                "Noto Sans CJK SC",
                "Droid Sans Fallback",
            ],
        ),
        (
            *b"Hira",
            &[
                "Noto Sans CJK JP",
                "Noto Sans CJK SC",
                "Noto Sans CJK TC",
                "Droid Sans Fallback",
            ],
        ),
        (
            *b"Kana",
            &[
                "Noto Sans CJK JP",
                "Noto Sans CJK SC",
                "Noto Sans CJK TC",
                "Droid Sans Fallback",
            ],
        ),
        (*b"Zsye", &["Noto Color Emoji"]),
        (*b"Zsym", &["Noto Sans Symbols", "Noto Color Emoji"]),
    ];

    for &(script, names) in safety_nets {
        let list = script_fallbacks.entry(script).or_default();
        for &name in names {
            if let Some(id) = collection.family_id(name) {
                if !list.contains(&id) {
                    list.push(id);
                }
            }
        }
    }

    let hani_families = script_fallbacks.get(b"Hani").map_or(0, Vec::len);
    let mut registered_scripts = 0usize;

    for (script, ids) in script_fallbacks {
        if ids.is_empty() {
            continue;
        }
        let key = fontique::FallbackKey::new(fontique::Script::from_bytes(script), None);
        let existing: Vec<fontique::FamilyId> = collection.fallback_families(key).collect();

        // Keep Latin's existing system fallbacks first; for non-Latin scripts prioritize our
        // resolved list ahead of any default fallback (which on Android often defaults to Roboto)
        // while still preserving existing entries at the tail and avoiding duplicates on re-entry.
        let mut merged = Vec::with_capacity(ids.len() + existing.len());
        let (first, second) = if script == *b"Latn" {
            (existing, ids)
        } else {
            (ids, existing)
        };
        for id in first.into_iter().chain(second) {
            if !merged.contains(&id) {
                merged.push(id);
            }
        }

        if collection.set_fallbacks(key, merged.into_iter()) {
            registered_scripts += 1;
        }
    }

    tracing::info!(
        registered_scripts,
        hani_families,
        "registered Android system font fallbacks"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_stock_aosp_fonts_xml_without_postscript_names() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<familyset version="23">
    <family name="sans-serif">
        <font weight="400" style="normal">Roboto-Regular.ttf</font>
        <font weight="700" style="normal">Roboto-Bold.ttf</font>
    </family>
    <alias name="arial" to="sans-serif" />
    <family lang="zh-Hans">
        <font weight="700" style="normal" index="2">NotoSansCJK-Bold.ttc</font>
        <font weight="400" style="italic" index="2">NotoSansCJK-Italic.ttc</font>
        <font weight="400" style="normal" index="2">NotoSansCJK-Regular.ttc</font>
        <font weight="400" style="normal" index="2" fallbackFor="serif">NotoSerifCJK-Regular.ttc</font>
    </family>
    <family lang="zh-Hant,zh-Bopo">
        <font weight="400" style="normal" index="3">NotoSansCJK-Regular.ttc</font>
    </family>
    <family lang="ja">
        <font weight="400" style="normal" index="0">NotoSansCJK-Regular.ttc</font>
    </family>
    <family lang="ko">
        <font weight="400" style="normal" index="1">NotoSansCJK-Regular.ttc</font>
    </family>
</familyset>"#;

        let families = parse_android_font_fallback_xml(xml);
        assert_eq!(families.len(), 4);

        // zh-Hans prefers Regular weight 400 + normal style and drops fallbackFor="serif".
        assert_eq!(families[0].langs, vec!["zh-Hans"]);
        let zh_hans = families[0].primary_font().expect("zh-Hans primary font");
        assert_eq!(zh_hans.file_name, "NotoSansCJK-Regular.ttc");
        assert_eq!(zh_hans.index, 2);
        assert_eq!(zh_hans.weight, 400);
        assert!(!zh_hans.is_italic);
        assert!(families[0]
            .fonts
            .iter()
            .all(|f| f.file_name != "NotoSerifCJK-Regular.ttc"));

        // zh-Hant,zh-Bopo -> index 3
        assert_eq!(families[1].langs, vec!["zh-Hant", "zh-Bopo"]);
        let zh_hant = families[1].primary_font().expect("zh-Hant primary font");
        assert_eq!(zh_hant.file_name, "NotoSansCJK-Regular.ttc");
        assert_eq!(zh_hant.index, 3);

        // ja -> index 0
        assert_eq!(families[2].langs, vec!["ja"]);
        let ja = families[2].primary_font().expect("ja primary font");
        assert_eq!(ja.file_name, "NotoSansCJK-Regular.ttc");
        assert_eq!(ja.index, 0);

        // ko -> index 1
        assert_eq!(families[3].langs, vec!["ko"]);
        let ko = families[3].primary_font().expect("ko primary font");
        assert_eq!(ko.file_name, "NotoSansCJK-Regular.ttc");
        assert_eq!(ko.index, 1);
    }

    #[test]
    fn parses_android_15_font_fallback_xml_multiline_comments_and_axes() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<!-- Android 15+/17 font_fallback.xml -->
<familyset>
    <family customizationType="new-named-family" name="mi-sans">
        <font weight="400" style="normal">MiSans-Regular.ttf</font>
    </family>
    <alias name="sans-serif-medium" to="sans-serif" weight="500" />
    <family
        lang="zh-Hans, zh-Hant"
        variant="compact">
        <!-- variable TTC with nested axis child tags -->
        <font
            index="2"
            style="normal"
            weight="400">
            NotoSansCJK-Regular.ttc
            <axis tag="wght" stylevalue="400" />
        </font>
        <font index="2" weight="700" style="normal">
            NotoSansCJK-Regular.ttc
            <axis tag="wght" stylevalue="700" />
        </font>
    </family>
    <family lang="und-Arab">
        <font style='normal' weight='400'>
            <!-- comment inside font -->
            NotoNaskhArabic-Regular.ttf
        </font>
    </family>
    <family lang="und-Thai">
        <font weight="400" style="normal">NotoSansThai-VF.ttf<axis tag="wght" stylevalue="400"/></font>
    </family>
    <family lang="und-Zsye">
        <font weight="400" style="normal">NotoColorEmoji.ttf</font>
    </family>
    <family lang="empty-self-closing" />
</familyset>"#;

        let families = parse_android_font_fallback_xml(xml);
        assert_eq!(families.len(), 4);

        assert_eq!(families[0].langs, vec!["zh-Hans", "zh-Hant"]);
        // Deduplicated variable-font entries collapse to weight 400.
        assert_eq!(families[0].fonts.len(), 1);
        assert_eq!(families[0].fonts[0].file_name, "NotoSansCJK-Regular.ttc");
        assert_eq!(families[0].fonts[0].index, 2);
        assert_eq!(families[0].fonts[0].weight, 400);

        assert_eq!(families[1].langs, vec!["und-Arab"]);
        assert_eq!(
            families[1].primary_font().unwrap().file_name,
            "NotoNaskhArabic-Regular.ttf"
        );
        assert_eq!(families[1].primary_font().unwrap().index, 0);

        assert_eq!(families[2].langs, vec!["und-Thai"]);
        assert_eq!(
            families[2].primary_font().unwrap().file_name,
            "NotoSansThai-VF.ttf"
        );

        assert_eq!(families[3].langs, vec!["und-Zsye"]);
        assert_eq!(
            families[3].primary_font().unwrap().file_name,
            "NotoColorEmoji.ttf"
        );
    }

    #[test]
    fn maps_android_lang_tags_to_iso15924_scripts() {
        assert_eq!(scripts_for_android_lang("zh-Hans"), vec![*b"Hani"]);
        assert_eq!(scripts_for_android_lang("zh-cn"), vec![*b"Hani"]);
        assert_eq!(scripts_for_android_lang("zh-SG"), vec![*b"Hani"]);
        assert_eq!(scripts_for_android_lang("zh"), vec![*b"Hani"]);
        assert_eq!(scripts_for_android_lang("zh-Hant"), vec![*b"Hani"]);
        assert_eq!(scripts_for_android_lang("zh-TW"), vec![*b"Hani"]);
        assert_eq!(scripts_for_android_lang("zh-HK"), vec![*b"Hani"]);
        assert_eq!(scripts_for_android_lang("zh-MO"), vec![*b"Hani"]);
        assert_eq!(
            scripts_for_android_lang("zh-Bopo"),
            vec![*b"Bopo", *b"Hani"]
        );
        assert_eq!(
            scripts_for_android_lang("ja"),
            vec![*b"Hira", *b"Kana", *b"Hani"]
        );
        assert_eq!(scripts_for_android_lang("ko"), vec![*b"Hang", *b"Hani"]);

        assert_eq!(scripts_for_android_lang("und-Arab"), vec![*b"Arab"]);
        assert_eq!(scripts_for_android_lang("und-thai"), vec![*b"Thai"]);
        assert_eq!(scripts_for_android_lang("und-DEVA"), vec![*b"Deva"]);
        assert_eq!(scripts_for_android_lang("und-Hebr"), vec![*b"Hebr"]);
        assert_eq!(scripts_for_android_lang("und-Cyrl"), vec![*b"Cyrl"]);
        assert_eq!(scripts_for_android_lang("und-Grek"), vec![*b"Grek"]);
        assert_eq!(scripts_for_android_lang("und-Khmr"), vec![*b"Khmr"]);
        assert_eq!(scripts_for_android_lang("und-Mymr"), vec![*b"Mymr"]);
        assert_eq!(scripts_for_android_lang("und-Laoo"), vec![*b"Laoo"]);
        assert_eq!(scripts_for_android_lang("und-Armn"), vec![*b"Armn"]);
        assert_eq!(scripts_for_android_lang("und-Geor"), vec![*b"Geor"]);
        assert_eq!(scripts_for_android_lang("und-Ethi"), vec![*b"Ethi"]);
        assert_eq!(scripts_for_android_lang("und-Beng"), vec![*b"Beng"]);
        assert_eq!(scripts_for_android_lang("und-Taml"), vec![*b"Taml"]);
        assert_eq!(scripts_for_android_lang("und-Telu"), vec![*b"Telu"]);
        assert_eq!(scripts_for_android_lang("und-Knda"), vec![*b"Knda"]);
        assert_eq!(scripts_for_android_lang("und-Mlym"), vec![*b"Mlym"]);
        assert_eq!(scripts_for_android_lang("und-Guru"), vec![*b"Guru"]);
        assert_eq!(scripts_for_android_lang("und-Gujr"), vec![*b"Gujr"]);
        assert_eq!(scripts_for_android_lang("und-Sinh"), vec![*b"Sinh"]);
        assert_eq!(scripts_for_android_lang("und-Tibt"), vec![*b"Tibt"]);
        assert_eq!(scripts_for_android_lang("und-Zsye"), vec![*b"Zsye"]);

        assert_eq!(scripts_for_android_lang("ar"), vec![*b"Arab"]);
        assert_eq!(scripts_for_android_lang("fa"), vec![*b"Arab"]);
        assert_eq!(scripts_for_android_lang("ur"), vec![*b"Arab"]);
        assert_eq!(scripts_for_android_lang("he"), vec![*b"Hebr"]);
        assert_eq!(scripts_for_android_lang("iw"), vec![*b"Hebr"]);
        assert_eq!(scripts_for_android_lang("th"), vec![*b"Thai"]);
        assert_eq!(scripts_for_android_lang("ru"), vec![*b"Cyrl"]);
        assert_eq!(scripts_for_android_lang("uk"), vec![*b"Cyrl"]);
        assert_eq!(scripts_for_android_lang("bg"), vec![*b"Cyrl"]);
        assert_eq!(scripts_for_android_lang("sr"), vec![*b"Cyrl"]);
        assert_eq!(scripts_for_android_lang("el"), vec![*b"Grek"]);
        assert_eq!(scripts_for_android_lang("hi"), vec![*b"Deva"]);
        assert_eq!(scripts_for_android_lang("mr"), vec![*b"Deva"]);
        assert_eq!(scripts_for_android_lang("ne"), vec![*b"Deva"]);
        assert_eq!(scripts_for_android_lang("bn"), vec![*b"Beng"]);
        assert_eq!(scripts_for_android_lang("ta"), vec![*b"Taml"]);
        assert_eq!(scripts_for_android_lang("te"), vec![*b"Telu"]);
        assert_eq!(scripts_for_android_lang("vi"), vec![*b"Latn"]);

        assert!(scripts_for_android_lang("").is_empty());
        assert!(scripts_for_android_lang("und").is_empty());
        assert!(scripts_for_android_lang("und-1234").is_empty());
    }

    #[test]
    fn orders_han_priority_by_user_locale() {
        let langs = ["ja", "ko", "zh-Hant", "zh-Hans"];

        let ordered_for = |locale: &str| -> Vec<&'static str> {
            let mut sorted = langs.to_vec();
            sorted.sort_by_key(|lang| locale_han_priority(locale, lang));
            sorted
        };

        assert_eq!(ordered_for("zh-CN"), vec!["zh-Hans", "zh-Hant", "ja", "ko"]);
        assert_eq!(ordered_for("en-US"), vec!["zh-Hans", "zh-Hant", "ja", "ko"]);
        assert_eq!(ordered_for("zh-TW"), vec!["zh-Hant", "zh-Hans", "ja", "ko"]);
        assert_eq!(ordered_for("zh-HK"), vec!["zh-Hant", "zh-Hans", "ja", "ko"]);
        assert_eq!(ordered_for("ja-JP"), vec!["ja", "zh-Hans", "zh-Hant", "ko"]);
        assert_eq!(ordered_for("ko-KR"), vec!["ko", "zh-Hans", "zh-Hant", "ja"]);

        // Hong Kong locale prefers zh-HK ahead of general zh-Hant when both are present.
        assert!(locale_han_priority("zh-HK", "zh-HK") < locale_han_priority("zh-HK", "zh-Hant"));
        assert!(locale_han_priority("zh-TW", "zh-Hant") < locale_han_priority("zh-TW", "zh-HK"));
    }
}
