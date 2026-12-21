//! What a mirror or a pattern copies, as its record says.
//!
//! A mirror's or pattern's record lists the features it copies by their object numbers: the tag of
//! its list class, a u16 count, the u16 numbers, the same tag again. The numbers are the file's
//! own; the numbering `archive` makes falls behind them in a large part (objects that bring in no
//! tag it knows), by more the further into the stream. So the numbers are not looked up but laid
//! against the features in order, with the numbers' lead changing as evenly as it can. The file
//! gives the lead itself at some features: where a class is brought in, the later features of that
//! class carry its number in their tags.

use std::collections::{BTreeMap, HashMap};

use super::{u16_at, u32_at, Feature};
use crate::archive::Record;

/// Kinds a mirror or pattern never names.
const UNLISTED: &[&str] = &["absorbed", "sketch", "plane", "sheetrule"];

/// How much likelier a listed number is the feature just before its pattern than another place
/// that fits the numbering equally well: twice the log of odds of four to one.
const JUST_BEFORE: f64 = 2.772588722239781;

/// The class an anchor is matched by. An extrude's class may have been corrected from KeyWords
/// after its tag was read, so all extrude classes are one family and the numbering decides which
/// of their introducing records a tag belongs to.
fn class_family(cls: &str) -> &str {
    match cls {
        "moExtrusion_c" | "moICE_c" | "moCut_c" => "extrude",
        _ => cls,
    }
}

/// Whether a mirror or pattern can name this feature: a sketch, on one plane or in space, only
/// marks a place in the numbering.
fn listable(f: &Feature) -> bool {
    !UNLISTED.contains(&f.kind.as_str()) && !f.cls.contains("ProfileFeature")
}

/// The object numbers a mirror's or pattern's record lists, from `at` up to `end`.
fn listed(b: &[u8], at: usize, end: usize) -> Vec<u32> {
    for k in at..end.min(b.len()).saturating_sub(12) {
        let tag = u16_at(b, k);
        if tag & 0x8000 == 0 || tag == 0xFFFF {
            continue;
        }
        let n = u16_at(b, k + 2) as usize;
        let after = k + 4 + 2 * n;
        if n == 0 || n > 40 || after + 8 > b.len() || u16_at(b, after) != tag || u16_at(b, after + 2) != 0 || u32_at(b, after + 4) != 1 {
            continue;
        }
        let nums: Vec<u32> = (0..n).map(|q| u16_at(b, k + 4 + 2 * q) as u32).collect();
        if nums.iter().all(|&x| x > 0 && x < 0x7FFF) {
            return nums;
        }
    }
    Vec::new()
}

/// One number to find the feature of.
#[derive(Clone, Copy)]
struct Wanted<'a> {
    /// It lies before this place in the stream.
    before: usize,
    /// It is the feature that brought in this class family.
    brings: Option<&'a str>,
    /// A mirror or pattern lists it (a class's number can go without a feature).
    listed: bool,
}

/// A feature a number can stand for: its place, the number counted for it, its class family,
/// whether it brought in its class, and whether a mirror or pattern can list it.
struct Place<'a> {
    offset: usize,
    counted: i64,
    family: &'a str,
    new_class: bool,
    listable: bool,
}

/// For each number, the place it stands for: aligned once, then again preferring the feature just
/// before each mirror or pattern where the numbering cannot tell two neighbours apart. How far the
/// preference reaches is set by how evenly the numbering ran the first time.
fn assign(wanted: &BTreeMap<u32, Wanted>, places: &[Place]) -> Option<HashMap<u32, usize>> {
    let (_, cost) = align(wanted, places, 0.0)?;
    align(wanted, places, JUST_BEFORE * cost / wanted.len() as f64).map(|x| x.0)
}

/// The place of each number (ascending), and the cost of the alignment.
fn align(wanted: &BTreeMap<u32, Wanted>, places: &[Place], preference: f64) -> Option<(HashMap<u32, usize>, f64)> {
    #[derive(Clone)]
    struct Way {
        last: Option<usize>,
        lead: f64,
        offset: f64,
        cost: f64,
        at: Vec<(u32, usize)>,
    }
    let mut ways = vec![Way { last: None, lead: 0.0, offset: 0.0, cost: 0.0, at: vec![] }];
    for (&num, w) in wanted {
        let mut next: Vec<Way> = Vec::new();
        let just_before = if w.listed { places.iter().rposition(|p| p.offset < w.before && p.listable) } else { None };
        for (i, p) in places.iter().enumerate() {
            if p.offset >= w.before || w.brings.is_some_and(|k| !(p.new_class && p.family == k)) || w.listed && !p.listable {
                continue;
            }
            let lead = (num as i64 - p.counted) as f64;
            let best = ways
                .iter()
                .filter(|s| s.last.is_none_or(|l| l < i))
                .map(|s| {
                    let d = lead - s.lead;
                    // (the numbering here only falls behind: a lead that shrinks is unlikely)
                    let c = d * d / ((p.offset as f64 - s.offset) / 1000.0 + 1.0) * if d < 0.0 { 9.0 } else { 1.0 };
                    (s.cost + c, s)
                })
                .min_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((cost, s)) = best {
                let mut at = s.at.clone();
                at.push((num, i));
                let cost = if just_before == Some(i) { cost - preference } else { cost };
                next.push(Way { last: Some(i), lead, offset: p.offset as f64, cost, at });
            }
        }
        if !next.is_empty() {
            ways = next;
        } else if w.listed {
            return None;
        }
    }
    ways.into_iter().min_by(|a, b| a.cost.total_cmp(&b.cost)).map(|w| (w.at.into_iter().collect(), w.cost))
}

/// Fills in `sources` of every mirror and pattern whose record lists them.
pub(crate) fn read_sources(b: &[u8], recs: &[Record], feats: &mut [Feature]) {
    let mut starts: Vec<usize> = feats.iter().filter(|f| f.kind != "absorbed").map(|f| f.offset).collect();
    starts.sort();
    let lists: Vec<(usize, Vec<u32>)> = (0..feats.len())
        .filter(|&i| feats[i].kind == "mirror" || feats[i].kind == "pattern")
        .filter_map(|i| {
            let at = feats[i].offset;
            let end = starts.iter().copied().find(|&o| o > at).unwrap_or(b.len());
            Some((i, listed(b, at, end))).filter(|x| !x.1.is_empty())
        })
        .collect();
    if lists.is_empty() {
        return;
    }
    let mut wanted: BTreeMap<u32, Wanted> = BTreeMap::new();
    for (i, nums) in &lists {
        for &n in nums {
            let w = wanted.entry(n).or_insert(Wanted { before: usize::MAX, brings: None, listed: true });
            w.before = w.before.min(feats[*i].offset);
        }
    }
    let known = |o: usize| recs.binary_search_by(|r| r.offset.cmp(&o));
    // Every feature that repeats an already introduced class carries that class's number in its
    // tag, and the object that introduced the class has the next number.
    let mut order: Vec<&Feature> = feats.iter().filter(|f| f.offset + 2 <= b.len()).collect();
    order.sort_by_key(|f| f.offset);
    for f in &order {
        let tag = u16_at(b, f.offset);
        if f.cls.is_empty() || tag & 0x8000 == 0 || tag == 0xFFFF {
            continue;
        }
        // (the object that brought the class in has the number after it)
        let n = (tag & 0x7FFF) as u32 + 1;
        let w = wanted.entry(n).or_insert(Wanted { before: usize::MAX, brings: None, listed: false });
        if w.brings.is_none() {
            w.brings = Some(class_family(&f.cls));
        }
        w.before = w.before.min(f.offset);
    }
    let places: Vec<(Place, String)> = order
        .iter()
        .filter_map(|f| {
            let counted = match known(f.offset) {
                Ok(k) => recs[k].number,
                Err(0) => return None,
                Err(k) => recs[k - 1].number + 1,
            };
            let place = Place {
                offset: f.offset,
                counted,
                family: class_family(&f.cls),
                new_class: u16_at(b, f.offset) == 0xFFFF,
                listable: listable(f),
            };
            Some((place, f.name.clone()))
        })
        .collect();
    let (places, names): (Vec<Place>, Vec<String>) = places.into_iter().unzip();
    let Some(at) = assign(&wanted, &places) else { return };
    for (i, nums) in lists {
        // (in the order they were built)
        let mut s: Vec<usize> = nums.iter().filter_map(|n| at.get(n).copied()).collect();
        s.sort();
        s.dedup();
        feats[i].sources = s.into_iter().map(|k| names[k].clone()).collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_of_a_mirror() {
        let mut b = vec![0u8; 8];
        b.extend([0x55, 0x81, 2, 0, 0x99, 0x18, 0x7C, 0x18, 0x55, 0x81, 0, 0, 1, 0, 0, 0]);
        b.extend([0u8; 16]);
        assert_eq!(listed(&b, 0, b.len()), vec![6297, 6268]);
        assert!(listed(&b, 9, b.len()).is_empty());
    }

    #[test]
    fn numbers_ahead_of_the_count() {
        let place = |offset, counted, family, new_class| Place { offset, counted, family, new_class, listable: true };
        // the count falls behind by more and more; the tag of a later mirror says by how much at
        // the one that brought the class in
        let places = [
            place(100_000, 1000, "cut", true),
            place(200_000, 2000, "cut", false),
            place(210_000, 2060, "mirror", true),
            place(300_000, 2900, "sheettab", false),
            place(302_000, 2924, "sheetedge", false),
        ];
        let mut w = BTreeMap::new();
        let l = |before| Wanted { before, brings: None, listed: true };
        w.insert(2390, l(210_000));
        w.insert(2460, Wanted { before: 250_000, brings: Some("mirror"), listed: false });
        w.insert(3500, l(320_000));
        w.insert(3530, l(320_000));
        let at = assign(&w, &places).unwrap();
        assert_eq!((at[&2390], at[&2460], at[&3500], at[&3530]), (1, 2, 3, 4));
    }

    #[test]
    fn a_near_tie_goes_to_the_feature_just_before_the_pattern() {
        let place = |offset, counted, family, listable| Place { offset, counted, family, new_class: false, listable };
        let places = [
            place(0, 0, "a", false),
            place(131_000, 2066, "hole", true),
            place(169_000, 2707, "pattern", true),
            place(177_000, 2732, "hole", true),
            place(283_000, 3828, "hole", true),
        ];
        let l = |before| Wanted { before, brings: None, listed: true };
        let w = BTreeMap::from([(2913, l(169_000)), (3829, l(212_000)), (6139, l(318_000))]);
        assert_eq!(align(&w, &places, 0.0).unwrap().0[&3829], 2);
        let at = assign(&w, &places).unwrap();
        assert_eq!((at[&2913], at[&3829], at[&6139]), (1, 3, 4));
        // a number that clearly belongs further back is not pulled forward
        assert_eq!(assign(&BTreeMap::from([(2100, l(400_000))]), &places).unwrap()[&2100], 1);
    }

    #[test]
    fn an_extrudes_anchor_is_the_class_the_numbering_fits() {
        // KeyWords corrects an extrude's class to boss or cut, so its tag can name either class
        let place = |offset, counted, cls, new_class, listable| Place { offset, counted, family: class_family(cls), new_class, listable };
        let places = [
            place(87_000, 600, "moProfileFeature_c", true, false),
            place(102_000, 640, "moExtrusion_c", true, true),
            place(121_000, 700, "moICE_c", true, true),
            place(149_000, 770, "moExtrusion_c", false, true),
            place(160_500, 803, "moRevolution_c", true, true),
            place(175_000, 841, "moRevolution_c", false, true),
        ];
        let l = |before| Wanted { before, brings: None, listed: true };
        let a = |before, brings| Wanted { before, brings: Some(brings), listed: false };
        let w = BTreeMap::from([
            (1325, a(124_000, "moProfileFeature_c")),
            (1903, a(149_000, "extrude")),
            (2275, l(190_000)),
            (2431, a(175_000, "moRevolution_c")),
            (2588, l(190_000)),
        ]);
        let at = assign(&w, &places).unwrap();
        assert_eq!((at[&1325], at[&1903], at[&2275], at[&2431], at[&2588]), (0, 2, 3, 4, 5));
    }
}
