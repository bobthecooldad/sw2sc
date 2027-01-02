//! SolidWorks Toolbox fastener designations to SolidCraft's Insert Fastener (`parts.insert`).
//! Ports `sw2sc/fasteners.py`; both read the same size table (see docs/fasteners.md).

use std::sync::OnceLock;

use regex::Regex;
use serde_json::{json, Value};

/// The standard SolidCraft builds, or its equivalent.
pub const SAME: &str = "same";
/// Same thread and use, some outside sizes differ.
pub const NEAR: &str = "near";
/// A different part on the same thread.
pub const SUBSTITUTE: &str = "substitute";

const FLATS: &str = "across flats differ from ISO at M10, M12, M14 and M22";
const HEAD: &str = "head sizes differ";
const LOW_HEAD: &str = "the original has a low head";
const CUP: &str = "the original has a cup point, this one is flat";

const STANDARDS: &[(&str, &str, &str, &str)] = &[
    ("ISO 4762", "socket_head_cap_screw", SAME, ""),
    ("DIN 912", "socket_head_cap_screw", SAME, ""),
    ("ANSI B18.3.1M", "socket_head_cap_screw", NEAR, HEAD),
    ("DIN 7984", "socket_head_cap_screw", SUBSTITUTE, LOW_HEAD),
    ("DIN 6912", "socket_head_cap_screw", SUBSTITUTE, LOW_HEAD),
    ("ISO 7380", "button_head_cap_screw", SAME, ""),
    ("ISO 7380-1", "button_head_cap_screw", SAME, ""),
    ("ISO 10642", "countersunk_socket_screw", SAME, ""),
    ("DIN 7991", "countersunk_socket_screw", NEAR, HEAD),
    ("ISO 7045", "pan_head_screw", SAME, ""),
    ("ISO 4014", "hex_bolt", SAME, ""),
    ("ISO 4017", "hex_bolt", SAME, ""),
    ("DIN 931", "hex_bolt", NEAR, FLATS),
    ("DIN 933", "hex_bolt", NEAR, FLATS),
    ("ANSI B18.2.3.5M", "hex_bolt", NEAR, HEAD),
    ("ISO 4032", "hex_nut", SAME, ""),
    ("ISO 4034", "hex_nut", NEAR, "grade C nut, height differs"),
    ("DIN 934", "hex_nut", NEAR, FLATS),
    ("ANSI B18.2.4.1M", "hex_nut", NEAR, "height may differ"),
    ("ISO 7040", "hex_nut", SUBSTITUTE, "the original is a taller nylon-insert lock nut"),
    ("DIN 985", "hex_nut", SUBSTITUTE, "the original is a nylon-insert lock nut"),
    ("ISO 4035", "hex_nut_thin", SAME, ""),
    ("DIN 439", "hex_nut_thin", NEAR, ""),
    ("ISO 4161", "hex_nut_flange", SAME, ""),
    ("DIN 6923", "hex_nut_flange", NEAR, ""),
    ("DIN 6334", "coupling_nut", SAME, ""),
    ("DIN 1624", "tee_nut", SAME, ""),
    ("ISO 7089", "washer", SAME, ""),
    ("DIN 125", "washer", NEAR, ""),
    ("ISO 10669", "washer", SUBSTITUTE, "the original is a washer for screw assemblies"),
    ("ISO 7092", "washer_narrow", SAME, ""),
    ("DIN 433", "washer_narrow", SAME, ""),
    ("ISO 7093", "washer_large", SAME, ""),
    ("DIN 9021", "washer_large", SAME, ""),
    ("ISO 7094", "washer_extra_large", SAME, ""),
    ("DIN 127", "spring_washer", SAME, ""),
    ("ISO 4026", "set_screw", SAME, ""),
    ("DIN 913", "set_screw", SAME, ""),
    ("ISO 4029", "set_screw", SUBSTITUTE, CUP),
    ("DIN 916", "set_screw", SUBSTITUTE, CUP),
    ("ISO 4027", "set_screw_cone", SAME, ""),
    ("DIN 914", "set_screw_cone", SAME, ""),
    ("ISO 4028", "set_screw_dog", SAME, ""),
    ("DIN 915", "set_screw_dog", SAME, ""),
    ("ISO 8734", "dowel_pin", SAME, ""),
    ("DIN 6325", "dowel_pin", SAME, ""),
    ("ISO 2338", "parallel_pin_unhardened", SAME, ""),
    ("DIN 7", "parallel_pin_unhardened", SAME, ""),
    ("DIN 7997", "wood_screw", SAME, ""),
    ("ISO 4016", "hex_bolt", NEAR, "grade C bolt"),
    ("ISO 4018", "hex_bolt", NEAR, "grade C screw"),
    ("ISO 8765", "hex_bolt", SAME, ""),
    ("ISO 8676", "hex_bolt", SAME, ""),
    ("ISO 8673", "hex_nut", SAME, ""),
    ("ISO 4033", "hex_nut", NEAR, "the original is taller"),
    ("ISO 8674", "hex_nut", NEAR, "the original is taller"),
    ("ISO 8675", "hex_nut_thin", SAME, ""),
    ("ISO 4036", "hex_nut_thin", NEAR, "no chamfer on the original"),
    ("ISO 7090", "washer", NEAR, "the original is chamfered"),
    ("ISO 7091", "washer", NEAR, "product grade C"),
    ("ISO 10511", "hex_nut", SUBSTITUTE, "the original is a nylon-insert lock nut"),
    ("DIN 960", "hex_bolt", NEAR, FLATS),
    ("DIN 961", "hex_bolt", NEAR, FLATS),
    ("DIN 601", "hex_bolt", NEAR, FLATS),
    ("DIN 558", "hex_bolt", NEAR, FLATS),
    ("DIN 555", "hex_nut", NEAR, FLATS),
    ("DIN 971-1", "hex_nut", NEAR, "height may differ"),
    ("DIN 971-2", "hex_nut", NEAR, "the original is taller"),
    ("DIN 7985", "pan_head_screw", NEAR, "head sizes differ"),
    ("DIN 982", "hex_nut", SUBSTITUTE, "the original is a nylon-insert lock nut"),
    ("GB 70.1", "socket_head_cap_screw", SAME, ""),
    ("GB 70.2", "button_head_cap_screw", SAME, ""),
    ("GB 70.3", "countersunk_socket_screw", SAME, ""),
    ("GB 818", "pan_head_screw", SAME, ""),
    ("GB 5782", "hex_bolt", SAME, ""),
    ("GB 5783", "hex_bolt", SAME, ""),
    ("GB 5785", "hex_bolt", SAME, ""),
    ("GB 5786", "hex_bolt", SAME, ""),
    ("GB 5780", "hex_bolt", NEAR, "grade C bolt"),
    ("GB 5781", "hex_bolt", NEAR, "grade C screw"),
    ("GB 6170", "hex_nut", SAME, ""),
    ("GB 6171", "hex_nut", SAME, ""),
    ("GB 6175", "hex_nut", NEAR, "the original is taller"),
    ("GB 6176", "hex_nut", NEAR, "the original is taller"),
    ("GB 41", "hex_nut", NEAR, "grade C nut, height differs"),
    ("GB 6172.1", "hex_nut_thin", SAME, ""),
    ("GB 6173", "hex_nut_thin", SAME, ""),
    ("GB 6174", "hex_nut_thin", NEAR, "no chamfer on the original"),
    ("GB 889.1", "hex_nut", SUBSTITUTE, "the original is a nylon-insert lock nut"),
    ("GB 889.2", "hex_nut", SUBSTITUTE, "the original is a nylon-insert lock nut"),
    ("GB 6072.2", "hex_nut", SUBSTITUTE, "the original is a nylon-insert lock nut"),
    ("GB 6177", "hex_nut_flange", NEAR, ""),
    ("GB 6177.1", "hex_nut_flange", NEAR, ""),
    ("GB 97.1", "washer", SAME, ""),
    ("GB 97.2", "washer", NEAR, "the original is chamfered"),
    ("GB 95", "washer", NEAR, "product grade C"),
    ("GB 97.5", "washer", SUBSTITUTE, "the original is a washer for screw assemblies"),
    ("GB 848", "washer_narrow", SAME, ""),
    ("GB 96", "washer_large", SAME, ""),
    ("GB 96.1", "washer_large", SAME, ""),
    ("GB 96.2", "washer_large", NEAR, "product grade C"),
    ("GB 5287", "washer_extra_large", SAME, ""),
    ("GB 93", "spring_washer", NEAR, "section may differ"),
    ("GB 77", "set_screw", SAME, ""),
    ("GB 78", "set_screw_cone", SAME, ""),
    ("GB 79", "set_screw_dog", SAME, ""),
    ("GB 80", "set_screw", SUBSTITUTE, CUP),
    ("GB 119.1", "parallel_pin_unhardened", SAME, ""),
    ("GB 119.2", "dowel_pin", SAME, ""),
    ("ANSI B18.2.1", "hex_cap_screw_inch", SAME, ""),
    ("ANSI B18.2.2", "hex_nut_inch", SAME, ""),
];

/// Families whose designation gives a length after the diameter.
const WITH_LENGTH: &[&str] = &["socket_head_cap_screw", "button_head_cap_screw", "countersunk_socket_screw", "pan_head_screw", "hex_bolt", "set_screw", "set_screw_cone", "set_screw_dog", "wood_screw", "socket_head_cap_screw_inch", "button_head_cap_screw_inch", "countersunk_socket_screw_inch", "set_screw_cup_inch", "hex_cap_screw_inch"];
const PINS: &[&str] = &["dowel_pin", "parallel_pin_unhardened"];
/// The families with a head end.
const HEADED: &[&str] = &["socket_head_cap_screw", "button_head_cap_screw", "countersunk_socket_screw", "pan_head_screw", "hex_bolt", "socket_head_cap_screw_inch", "button_head_cap_screw_inch", "countersunk_socket_screw_inch", "hex_cap_screw_inch"];
/// DIN 125 names a washer by its hole, not by its thread.
const DIN125_HOLES: &[(f64, f64)] = &[(3.2, 3.0), (4.3, 4.0), (5.3, 5.0), (6.4, 6.0), (8.4, 8.0), (10.5, 10.0), (13.0, 12.0), (15.0, 14.0), (17.0, 16.0), (21.0, 20.0), (25.0, 24.0), (31.0, 30.0)];

fn library() -> &'static Value {
    static TABLE: OnceLock<Value> = OnceLock::new();
    TABLE.get_or_init(|| serde_json::from_str(include_str!("../../../sw2sc/solidcraft_fasteners.json")).expect("the fastener table is JSON"))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Match {
    pub family: &'static str,
    pub size: String,
    /// mm
    pub length: Option<f64>,
    pub fit: &'static str,
    pub note: &'static str,
}

impl Match {
    /// The parameters `parts.insert` takes; a position is the caller's.
    pub fn params(&self) -> Value {
        let mut p = json!({"family": self.family, "size": self.size});
        if let Some(l) = self.length {
            p["length"] = json!(l);
        }
        p
    }
}

const NO_INCH: &str = r"heavy|square|lock ?nut|prevailing|flange|shoulder|machine|self.?tap|wood";
/// The words of a Toolbox inch part's file name (or designation) that name one family.
const INCH_WORDS: &[(&str, &str)] = &[
    (r"button head", "button_head_cap_screw_inch"),
    (r"socket.*(?:countersunk|flat head)|(?:countersunk|flat head).*socket", "countersunk_socket_screw_inch"),
    (r"socket head|socket (?:head )?cap|\bshcs", "socket_head_cap_screw_inch"),
    (r"set screw.*cup|cup.*set screw", "set_screw_cup_inch"),
    (r"hex (?:head )?(?:bolt|cap screw|screw)", "hex_cap_screw_inch"),
    (r"hex (?:jam )?nut", "hex_nut_inch"),
];

/// The standard a designation names, and where its size starts.
fn standard_in(text: &str) -> Option<(String, usize)> {
    static STD: OnceLock<Regex> = OnceLock::new();
    static YEAR: OnceLock<Regex> = OnceLock::new();
    let std = STD.get_or_init(|| Regex::new(r"(?i)\bANSI[\s_]*B\s*(18(?:\.\d+)+)(\s?M\b)?|\bGB(?:\s*[/_]\s*T)?[\s_/-]*T?\s*(\d+(?:\.\d+)?)|\b(?:DIN\s+(?:EN\s+)?)?(ISO)\s*-?\s*(\d+(?:-\d\b)?)|\b(DIN)\s*-?\s*(\d+(?:-\d\b)?)").unwrap());
    let year = YEAR.get_or_init(|| Regex::new(r"^\s*[-:]\s*(?:19|20)\d\d\b").unwrap());
    let c = std.captures(text)?;
    let name = if let Some(n) = c.get(1) {
        format!("ANSI B{}{}", n.as_str(), if c.get(2).is_some() { "M" } else { "" })
    } else if let Some(n) = c.get(3) {
        format!("GB {}", n.as_str())
    } else {
        let name = format!("{} {}", c.get(4).or(c.get(6))?.as_str().to_uppercase(), c.get(5).or(c.get(7))?.as_str());
        if STANDARDS.iter().any(|s| s.0 == name) {
            name
        } else {
            name.split('-').next()?.to_string() // a part of the standard, as DIN 125-1
        }
    };
    let end = c.get(0)?.end();
    Some((name, end + year.find(&text[end..]).map_or(0, |y| y.end())))
}

/// `0.25`, `1/4`, `1-1/2` or `#10` in inches.
fn inches(text: &str) -> Option<f64> {
    if let Some(n) = text.strip_prefix('#') {
        return Some(0.060 + 0.013 * n.parse::<f64>().ok()?);
    }
    let (whole, rest) = text.rsplit_once('-').unwrap_or(("0", text));
    let (top, bottom) = rest.split_once('/').unwrap_or((rest, "1"));
    Some(whole.parse::<f64>().ok()? + top.parse::<f64>().ok()? / bottom.parse::<f64>().ok()?)
}

/// SolidCraft's size name in an inch family for a thread (`0.25, 20` is `1/4-20 UNC`).
pub fn inch_size(family: &str, diameter: f64, tpi: u32) -> Option<String> {
    let sizes = library()["families"][family]["sizes"].as_object()?;
    sizes.keys().find(|name| {
        let Some((d, rest)) = name.split_once('-') else { return false };
        rest.split_once(' ').is_some_and(|(n, series)| series.starts_with("UN") && n.parse() == Ok(tpi)) && inches(d).is_some_and(|d| (d - diameter).abs() < 0.0005)
    }).cloned()
}

fn stem_of(path: &str) -> &str {
    let name = path.rsplit(['\\', '/']).next().unwrap_or(path);
    name.rsplit_once('.').map_or(name, |p| p.0)
}

/// A Toolbox ANSI inch part: its file's name tells the kind, its configuration the thread and
/// length. None when it isn't one; Some(None) where SolidCraft has nothing for it.
fn inch(designation: &str, file: &str) -> Option<Option<Match>> {
    static INCH: OnceLock<Regex> = OnceLock::new();
    let found = standard_in(designation);
    let standard = found.as_ref().map_or("", |f| f.0.as_str());
    let listed = STANDARDS.iter().find(|s| s.0 == standard && s.1.ends_with("_inch")).map(|s| s.1);
    let family = match listed {
        Some(f) => f,
        None if stem_of(file).to_lowercase().ends_with("_ai") || (standard.starts_with("ANSI B18") && !standard.ends_with('M')) => {
            let text = format!("{} {designation}", stem_of(file).replace('_', " "));
            let has = |words: &str| Regex::new(&format!("(?i){words}")).is_ok_and(|r| r.is_match(&text));
            if has(NO_INCH) {
                return Some(None);
            }
            match INCH_WORDS.iter().find(|w| has(w.0)) {
                Some(w) => w.1,
                None => return Some(None),
            }
        }
        None => return None,
    };
    let thread = INCH.get_or_init(|| Regex::new(r"(?i)(?:^|[^\w./])(#\d+|\d+-\d+/\d+|\d+/\d+|\d*\.\d+|\d+)\s*-\s*(\d{1,2})(?:\s*(?:UNC|UNF))?(?:\s*x\s*(#\d+|\d+-\d+/\d+|\d+/\d+|\d*\.\d+|\d+)|[^\d]|$)").unwrap());
    let read = (|| {
        let m = thread.captures(&designation[found.as_ref().map_or(0, |f| f.1)..])?;
        let size = inch_size(family, inches(&m[1])?, m[2].parse().ok()?)?;
        let length = match m.get(3) {
            Some(l) if !family.starts_with("hex_nut") => Some((inches(l.as_str())? * 25.4 * 1e4).round() / 1e4),
            _ => None,
        };
        Some(Match { family, size, length, fit: SAME, note: "" })
    })();
    Some(read)
}

/// What SolidCraft's library has for a Toolbox designation such as `Washer ISO 7089 - 10`; None
/// where it names no standard in the table, or a size SolidCraft lacks. `file` is the part file's
/// name, which tells what an inch part is.
pub fn convert(designation: &str, file: &str) -> Option<Match> {
    static METRIC: OnceLock<Regex> = OnceLock::new();
    static BARE: OnceLock<Regex> = OnceLock::new();
    static NUM: OnceLock<Regex> = OnceLock::new();
    let metric = METRIC.get_or_init(|| Regex::new(r"(?i)\bM\s?(\d+(?:\.\d+)?)((?:\s*x\s*\d+(?:\.\d+)?){0,2})").unwrap());
    let bare = BARE.get_or_init(|| Regex::new(r"(?i)^\s*-?\s*(?:[A-Z]\s+)?(\d+(?:\.\d+)?)((?:\s*x\s*\d+(?:\.\d+)?){0,2})").unwrap());
    let num = NUM.get_or_init(|| Regex::new(r"\d+(?:\.\d+)?").unwrap());

    if let Some(found) = inch(designation, file) {
        return found;
    }
    let (name, end) = standard_in(designation)?;
    let &(standard, family, fit, note) = STANDARDS.iter().find(|s| s.0 == name)?;
    let rest = &designation[end..];
    let (m, by_hole) = match metric.captures(rest) {
        Some(m) => (m, false),
        None => (bare.captures(rest)?, standard == "DIN 125"),
    };
    let mut d: f64 = m[1].parse().ok()?;
    if by_hole {
        d = DIN125_HOLES.iter().find(|h| h.0 == d).map_or(d, |h| h.1);
    }
    let extra: Vec<f64> = num.find_iter(&m[2]).filter_map(|v| v.as_str().parse().ok()).collect();
    let (mut length, mut pitch) = (None, None);
    if WITH_LENGTH.contains(&family) || PINS.contains(&family) {
        length = extra.last().copied();
        if extra.len() == 2 {
            pitch = Some(extra[0]);
        }
    } else {
        pitch = extra.first().copied();
    }
    let sizes = &library()["families"][family]["sizes"];
    let mut size = if PINS.contains(&family) || family == "wood_screw" { format!("{d}") } else { format!("M{d}") };
    let row = sizes.get(&size)?;
    if let (Some(p), Some(coarse)) = (pitch, row["pitch"].as_f64()) {
        if p != coarse {
            row["fine"].as_array()?.iter().find(|f| f.as_f64() == Some(p))?;
            size = format!("{size}x{p}");
        }
    }
    Some(Match { family, size, length, fit, note })
}

/// Where to put SolidCraft's part (its box `have`) so that it fills the box `want` SolidWorks
/// saved for the Toolbox configuration, both `[lo x, y, z, hi x, y, z]` in mm: a 4x4
/// `m[column][row]` in the Toolbox part's own frame, or None when the sizes don't agree. The
/// Toolbox files put a screw's head at the low end of its axis, SolidCraft at +z. A near or
/// substitute part may differ by what the standards do; a screw's tip stays put.
pub fn placement(family: &str, have: &[f64; 6], want: &[f64; 6], fit: &str) -> Option<[[f64; 4]; 4]> {
    let size: [f64; 3] = std::array::from_fn(|k| want[k + 3] - want[k]);
    let headed = HEADED.contains(&family);
    let mut best: Option<(f64, [[f64; 4]; 4])> = None;
    // the 24 proper turns that keep the axes on the axes; turn[column] = (row, sign)
    for p in [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
        let odd = [(0, 1), (0, 2), (1, 2)].iter().filter(|&&(i, j)| p[i] > p[j]).count() % 2 == 1;
        for bits in 0..8 {
            let s: [f64; 3] = std::array::from_fn(|k| if bits & (4 >> k) == 0 { 1.0 } else { -1.0 });
            if s[0] * s[1] * s[2] * if odd { -1.0 } else { 1.0 } < 0.0 {
                continue;
            }
            let (mut lo, mut hi) = ([0.0; 3], [0.0; 3]);
            for c in 0..3 {
                let (a, b) = (have[c] * s[c], have[c + 3] * s[c]);
                (lo[p[c]], hi[p[c]]) = (a.min(b), a.max(b));
            }
            let axis: usize = p[2];
            // a screw's length has to agree closely, a nut's or washer's height differs
            // between grades
            let mut along = if WITH_LENGTH.contains(&family) || PINS.contains(&family) { 0.5 } else { 0.3 + 0.1 * size[axis] };
            let mut share = 0.03;
            if fit != SAME {
                along = f64::max(along, 0.4 * (0..3).filter(|&r| r != axis).map(|r| size[r]).fold(f64::INFINITY, f64::min));
                share = 0.2;
            }
            let miss: [f64; 3] = std::array::from_fn(|r| ((hi[r] - lo[r]) - size[r]).abs());
            if (0..3).any(|r| miss[r] > if r == axis { along } else { 0.3 + share * size[r] }) {
                continue;
            }
            if headed && s[2] > 0.0 {
                continue;
            }
            let mut to: [f64; 3] = std::array::from_fn(|r| (want[r] + want[r + 3] - lo[r] - hi[r]) / 2.0);
            if headed {
                to[axis] = want[axis + 3] - hi[axis]; // the tip end
            }
            let score = (miss.iter().sum::<f64>() * 1e6).round();
            if best.is_none_or(|b| score < b.0) {
                let mut m = [[0.0; 4]; 4];
                for c in 0..3 {
                    m[c][p[c]] = s[c];
                }
                m[3] = [to[0], to[1], to[2], 1.0];
                best = Some((score, m));
            }
        }
    }
    best.map(|b| b.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is(text: &str, family: &str, size: &str, length: Option<f64>, fit: &str) {
        let m = convert(text, "").unwrap_or_else(|| panic!("{text}"));
        assert_eq!((m.family, m.size.as_str(), m.length, m.fit), (family, size, length, fit), "{text}");
    }

    #[test]
    fn toolbox_designations() {
        is("ISO 4762 M8 x 45 - 28N", "socket_head_cap_screw", "M8", Some(45.0), SAME);
        is("Washer ISO 7089 - 10", "washer", "M10", None, SAME);
        is("ISO 7040-M12-N", "hex_nut", "M12", None, SUBSTITUTE);
        is("ISO 7045 - M3 x 25 - Z - 25S", "pan_head_screw", "M3", Some(25.0), SAME);
        is("DIN 7984 - M3 x 6 --- 4.5N", "socket_head_cap_screw", "M3", Some(6.0), SUBSTITUTE);
        is("WASHER - DIN 125-1 - B 21", "washer", "M20", None, NEAR);
        is("HEX NUT - ANSI B 18.2.4.1 M - M20 X 2.5", "hex_nut", "M20", None, NEAR);
        is("SCREW - ANSI B18.3.1M X M12 X 1.75 X 50", "socket_head_cap_screw", "M12", Some(50.0), NEAR);
        is("ISO 4762 M10 x 1.25 x 30", "socket_head_cap_screw", "M10x1.25", Some(30.0), SAME);
        is("ISO 4032 - M8 x 1", "hex_nut", "M8x1", None, SAME);
        for gap in ["Circlip DIN 472 - 13 x 1", "ISO 4762 M18 x 40", "ISO 7380 M10 x 1.25 x 30", "Bracket M8 side", "Default"] {
            assert_eq!(convert(gap, ""), None, "{gap}");
        }
    }

    #[test]
    fn every_family_is_in_the_table() {
        for s in STANDARDS {
            assert!(library()["families"][s.1]["sizes"].is_object(), "{}", s.1);
        }
    }

    #[test]
    fn standards_and_inch() {
        is("GB/T 70.1-2000 M8 x 45", "socket_head_cap_screw", "M8", Some(45.0), SAME);
        is("GB_T 5783-2016 M10x30 --- N", "hex_bolt", "M10", Some(30.0), SAME);
        is("GB/T 97.1-2002 - 10", "washer", "M10", None, SAME);
        is("ISO 4762:2004 M5 x 12", "socket_head_cap_screw", "M5", Some(12.0), SAME);
        let m = convert("SHCS 0.25-20x0.75-HX-N", "socket head cap screw_ai.sldprt").unwrap();
        assert_eq!((m.family, m.size.as_str(), m.length), ("socket_head_cap_screw_inch", "1/4-20 UNC", Some(19.05)));
        let m = convert("HNUT 0.3750-16-D-N", "hex nut_ai.sldprt").unwrap();
        assert_eq!((m.family, m.size.as_str(), m.length), ("hex_nut_inch", "3/8-16 UNC", None));
        assert_eq!(convert("HBOLT 0.5000-13x2-N", "heavy hex bolt_ai.sldprt"), None);
    }

    #[test]
    fn placing() {
        let screw = [-2.75, -2.75, -12.0, 2.75, 2.75, 3.0];
        let m = placement("socket_head_cap_screw", &screw, &[0.0, -2.75, -2.75, 15.0, 2.75, 2.75], SAME).unwrap();
        // the head's top at x = 0, the tip at x = 15
        assert_eq!((m[2][0] * 3.0 + m[3][0], m[2][0] * -12.0 + m[3][0]), (0.0, 15.0));
        assert!(placement("socket_head_cap_screw", &screw, &[0.0, -2.75, -2.75, 11.0, 2.75, 2.75], SAME).is_none());
        // a DIN 934 M10 nut is wider across its flats than the ISO one
        let iso = [-9.238, -8.0, 0.0, 9.238, 8.0, 8.4];
        let din = [-9.815, -8.5, -8.0, 9.815, 8.5, 0.0];
        assert!(placement("hex_nut", &iso, &din, SAME).is_none() && placement("hex_nut", &iso, &din, NEAR).is_some());
        assert!(placement("hex_nut", &[-13.856, -12.0, 0.0, 13.856, 12.0, 14.8], &[-12.0, -13.856, -15.9, 12.0, 13.856, 0.0], NEAR).is_some());
    }
}
