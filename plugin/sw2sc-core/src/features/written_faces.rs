//! The edges of rounds in old files, where a face is written once and named by its number after
//! that (port of `sw2sc/written_faces.py`).
//!
//! Newer files write each selected edge as four whole face references. Older ones store every
//! object once: the first time in full, afterwards as the two-byte number it got when it was
//! written. Numbers run through the whole stream, one for each class name and one for each object,
//! so a number is known once one object near it is. A selection is a count and that many lists of
//! four words: the two faces that meet at the edge, then the two at its ends. Each word is a face
//! in full or a number.
//!
//! The first number of a selection isn't written. It is the one at which every number the
//! selection uses lands on a face written before it. A selection whose words don't all resolve is
//! left out.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::OnceLock;

use regex::bytes::Regex;

use super::sketch::Tags;
use crate::archive::Record;
use super::{find_in, FaceRef};

const MAX_EDGES: usize = 400;

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).unwrap())
}

fn head_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"(?s-u)\x01\x00{7}\x04\x00\x00\x00\x00[\x02\x03]\x00\x00")
}

/// Inside the record of an edge that was made.
fn made_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"(?s-u)\xff{16}\x00{9,24}")
}

fn made_list_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"(?s-u)[\x00-\xff][\x80-\xff]\x01\x00{7}\x04\x00\x00\x00\x00\x05\x00\x00")
}

/// The first match between `s` and `e`: (start, end).
fn search(r: &Regex, b: &[u8], s: usize, e: usize) -> Option<(usize, usize)> {
    let e = e.min(b.len());
    let m = r.find(b.get(s..e)?)?;
    Some((s + m.start(), s + m.end()))
}

fn rfind(b: &[u8], what: &[u8], s: usize, e: usize) -> Option<usize> {
    b.get(s..e.min(b.len()))?.windows(what.len()).rposition(|w| w == what).map(|i| s + i)
}

fn u16_in(b: &[u8], i: usize) -> Option<u32> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?) as u32)
}

fn u32_in(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

/// An object's class: (class name when it is written here, its tag, where the object goes on).
fn class(b: &[u8], i: usize) -> Option<(Option<String>, Option<u32>, usize)> {
    let t = u16_in(b, i)?;
    if t == 0xffff {
        let n = u16_in(b, i + 4)? as usize;
        let name = b.get(i + 6..i + 6 + n)?;
        if !(4..60).contains(&n) || !name.is_ascii() {
            return None;
        }
        return Some((Some(String::from_utf8_lossy(name).into_owned()), None, i + 6 + n));
    }
    (t >= 0x8000).then_some((None, Some(t), i + 2))
}

fn text(b: &[u8], i: usize) -> Option<usize> {
    if b.get(i..i + 3)? != [0xff, 0xfe, 0xff] {
        return None;
    }
    let n = u16_in(b, i + 3)? as usize & 0xff;
    Some(if n < 255 { i + 4 + 2 * n } else { i + 6 + 2 * u16_in(b, i + 4)? as usize })
}

/// A face written in full: its class, feature, number there, own object number (from the
/// selection's first), the number of the save record it names, and that record's when written here.
#[derive(Clone, Debug)]
struct Face {
    name: Option<String>,
    tag: Option<u32>,
    fid: u32,
    value: u32,
    ended: bool,
    number: i64,
    next: i64,
    after: usize,
    save: i64,
    save_here: Option<i64>,
}

fn face(b: &[u8], i: usize, n: i64) -> Option<Face> {
    let (name, tag, i) = class(b, i)?;
    let number = n + name.is_some() as i64;
    let mut n = number + 1;
    if u16_in(b, i)? >= 0x8000 {
        return None;
    }
    let (reference, _, mut i) = class(b, i + 2)?;
    n += reference.is_some() as i64 + 1;
    let save = u16_in(b, i)? as i64;
    let mut save_here = None;
    if save >= 0x8000 {
        let (record, _, at) = class(b, i)?;
        i = at;
        n += record.is_some() as i64;
        save_here = Some(n);
        n += 1;
        for _ in 0..2 {
            // the file's folder and name
            if u16_in(b, i)? >= 0x8000 {
                let (string, _, at) = class(b, i)?;
                n += string.is_some() as i64 + 1;
                i = text(b, at)?;
            } else {
                i += 2;
            }
        }
        i = text(b, text(b, i + 7)?)?;
        // a last text stands 17 bytes on, or a few more in a record kept from an older save
        let last = find_in(b, &[0xff, 0xfe, 0xff], i + 17, i + 30)?;
        i = text(b, last)? + 12;
    } else {
        i += 2;
    }
    let (fid, value) = (u32_in(b, i)?, u32_in(b, i + 8)?);
    i += 12;
    let ended = matches!(b.get(i..i + 4), Some([0xff | 0xfe, 0xff, 0xff, 0xff]));
    Some(Face { name, tag, fid, value, ended, number, next: n, after: i + 4 * ended as usize, save, save_here })
}

/// The faces written in full between `s` and `e`, by where they start.
fn faces(b: &[u8], s: usize, e: usize, fids: &HashSet<u32>) -> BTreeMap<usize, Face> {
    let e = e.min(b.len());
    let mut out = BTreeMap::new();
    let mut i = s;
    while i < e {
        // a class tag, a number, and another class tag
        let m = (i..e.saturating_sub(5)).find(|&o| b[o + 1] >= 0x80 && b[o + 3] < 0x80 && b[o + 5] >= 0x80);
        let named = find_in(b, b"SurfIdRep_c", i, m.unwrap_or(e));
        let at = named.and_then(|x| rfind(b, &[0xff, 0xff], s.max(x.saturating_sub(40)), x));
        i = m.unwrap_or(e);
        for o in [at, Some(i)].into_iter().flatten().filter(|&o| o < e) {
            if let Some(f) = face(b, o, 0).filter(|f| fids.contains(&f.fid) && f.value < 4096 && f.after <= e) {
                i = f.after - 1;
                out.insert(o, f);
                break;
            }
        }
        i += 1;
    }
    out
}

/// A face written here (its number from the selection's first) or the number of an earlier one.
#[derive(Clone, Copy, Debug)]
enum Word {
    Here(i64),
    Number(i64),
}

#[derive(Default)]
struct Selection {
    faces: BTreeMap<i64, Face>,
    saves_here: BTreeSet<i64>,
    saves: BTreeSet<i64>,
    names: Vec<(i64, String)>,
    lists: Vec<i64>,
    words: Vec<[Word; 4]>,
    first_tag: Option<i64>,
    numbered: bool,
    made: Option<i64>,
}

impl Selection {
    fn read(b: &[u8], s: usize, e: usize, fids: &HashSet<u32>) -> Option<Selection> {
        let m = search(head_re(), b, s, e)?.0;
        let mut head = m.checked_sub(2)?;
        if &b[head..m] == b"_c" {
            head = rfind(b, &[0xff, 0xff], s.max(m.saturating_sub(40)), m)?;
        }
        let count = u16_in(b, head.checked_sub(2)?)? as usize;
        if !(1..=MAX_EDGES).contains(&count) {
            return None;
        }
        let mut x = Selection::default();
        // the round's own faces end where the count stands
        let before: HashMap<usize, usize> = faces(b, s, head, fids).into_iter().map(|(o, f)| (f.after, o)).collect();
        let (mut own, mut at) = (Vec::new(), head - 2);
        while let Some(&o) = before.get(&at) {
            own.insert(0, o);
            at = o;
        }
        let mut n = 0;
        for (k, &o) in own.iter().enumerate() {
            let f = x.add(b, o, n)?;
            n = f.next;
            if k == 1 && x.names.first().is_some_and(|c| c.0 == 0) {
                x.first_tag = f.tag.map(|t| (t & 0x7fff) as i64); // the class written with the first face
            }
        }
        let mut i = head;
        for _ in 0..count {
            let (name, _, at) = class(b, i)?;
            i = at;
            if let Some(name) = name {
                x.names.push((n, name));
                n += 1;
            }
            x.lists.push(n);
            n += 1;
            if b.get(i..i + 8)? != [1, 0, 0, 0, 0, 0, 0, 0] || u32_in(b, i + 8)? != 4 || u16_in(b, i + 36)? != 0 {
                return None;
            }
            i += 38;
            let mut words = [Word::Number(0); 4];
            for w in &mut words {
                let v = u16_in(b, i)?;
                if v >= 0x8000 {
                    let f = x.add(b, i, n)?;
                    if !fids.contains(&f.fid) {
                        return None;
                    }
                    (n, i) = (f.next, f.after);
                    *w = Word::Here(f.number);
                } else {
                    *w = Word::Number(v as i64);
                    i += 2;
                }
            }
            x.words.push(words);
            i += b[i.min(b.len())..(i + 8).min(b.len())].iter().take_while(|&&c| c == 0).count();
            // some lists hold more before the next one's class tag: go on at the next list
            if x.words.len() < count && u16_in(b, i)? < 0x8000 {
                i = search(head_re(), b, i, i + 40).map_or(i, |m| m.0 - 2);
            }
        }
        x.numbered = x.words.iter().flatten().any(|w| matches!(w, Word::Number(v) if *v != 0));
        x.made = x.read_made(b, i, e, n);
        Some(x)
    }

    fn add(&mut self, b: &[u8], i: usize, n: i64) -> Option<Face> {
        let f = face(b, i, n)?;
        if let Some(name) = &f.name {
            self.names.push((n, name.clone()));
        }
        match f.save_here {
            None => self.saves.insert(f.save),
            Some(h) => self.saves_here.insert(h),
        };
        self.faces.insert(f.number, f.clone());
        Some(f)
    }

    /// The edges the round made follow, each with the number of its list or a list of its own,
    /// whose faces later rounds can name. Returns the first number.
    fn read_made(&mut self, b: &[u8], i: usize, e: usize, mut n: i64) -> Option<i64> {
        let first = search(made_re(), b, i, e)?;
        // (a list of its own can stand there instead)
        let number = u16_in(b, first.1).filter(|&v| v < 0x8000).map(|v| v as i64);
        if !u16_in(b, i).is_some_and(|v| (0x8000..0xffff).contains(&v)) {
            return number;
        }
        let count = u16_in(b, i + 2).unwrap_or(0) as usize;
        let mut at = i + 4;
        n += 1;
        'edges: for _ in 0..count.min(MAX_EDGES) {
            let Some(m) = search(made_re(), b, at, e) else { break };
            n += 2;
            at = m.1;
            let Some(own) = search(made_list_re(), b, m.1 - 2, m.1 + 20) else { continue };
            n += 1;
            let mut j = own.0 + 40;
            for _ in 0..4 {
                let Some(v) = u16_in(b, j) else { break 'edges };
                if v >= 0x8000 {
                    let Some(f) = self.add(b, j, n) else { break 'edges };
                    (n, j) = (f.next, f.after);
                } else {
                    j += 2;
                }
            }
            at = j;
        }
        number
    }

    /// The number of the selection's first object, or None. `classes`: numbers of the classes this
    /// stream names; `above`: the last number known to be used before; `known`: the faces
    /// numbered before this selection, where they are known.
    fn start(&self, classes: &HashMap<&str, i64>, above: i64, known: &HashMap<i64, Face>) -> Option<i64> {
        if self.first_tag.is_some() {
            return self.first_tag;
        }
        let used: BTreeSet<i64> = self.words.iter().flatten().filter_map(|w| match w {
            Word::Number(v) if *v != 0 => Some(*v),
            _ => None,
        }).collect();
        let last = *self.lists.last()?;
        let mut cand: BTreeSet<i64> = self.names.iter().filter_map(|(n, name)| Some(classes.get(name.as_str())? - n)).collect();
        cand.extend(used.iter().flat_map(|w| self.faces.keys().map(move |n| w - n)));
        cand.extend(self.saves.iter().flat_map(|x| self.saves_here.iter().map(move |n| x - n)));
        cand.extend(self.made.map(|m| m - last));
        let mut best: Vec<(i64, i64)> = Vec::new();
        'candidates: for start in cand {
            if start <= above || self.saves.iter().any(|x| *x >= start && !self.saves_here.contains(&(x - start))) {
                continue;
            }
            let lands = used.iter().filter(|w| **w >= start || known.contains_key(w)).count();
            let mut score = 20 * lands as i64 + 20 * self.saves.range(start..).count() as i64;
            score += 18 * (self.made == Some(last + start)) as i64;
            for (number, words) in self.lists.iter().zip(&self.words) {
                let mut top = *number;
                for w in words {
                    match *w {
                        Word::Here(n) => top = n,
                        // it names no face, or one written after it
                        Word::Number(v) if v >= start && (!self.faces.contains_key(&(v - start)) || v - start > top) => continue 'candidates,
                        _ => {}
                    }
                }
                let e = words.map(|w| match w { Word::Here(n) => n + start, Word::Number(v) => v });
                score += 10 * (e[2] == e[3] && e[..2].contains(&e[2])) as i64; // a closed edge
            }
            best.push((score, start));
        }
        best.sort_by(|a, b| b.cmp(a));
        match best.as_slice() {
            [one] => Some(one.1),
            [one, two, ..] if one.0 > two.0 => Some(one.1),
            _ => None,
        }
    }
}

/// Faces by number, from the records' own numbering: exact for faces written before the first
/// round, and off by a few objects more after each round. A round's first number is then close to
/// its first face's record: the one its own numbers give where that is close, else the one there
/// that most numbers used by any round land on.
const RUN_GAP: i64 = 8;
const RUN_DRIFT: i64 = 16;

fn by_records(read: &BTreeMap<usize, Selection>, faces: &BTreeMap<usize, Face>, records: &[Record], classes: &HashMap<&str, i64>) -> HashMap<i64, Face> {
    let numbers: BTreeMap<usize, i64> = records.iter().map(|r| (r.offset, r.number)).collect();
    let Some(&first) = read.keys().next() else { return HashMap::new() };
    let mut known: HashMap<i64, Face> = faces.range(..first).filter_map(|(at, f)| Some((*numbers.get(at)?, f.clone()))).collect();
    let wanted: BTreeSet<i64> = read.values().flat_map(|x| x.words.iter().flatten()).filter_map(|w| match w {
        Word::Number(v) if *v != 0 => Some(*v),
        _ => None,
    }).collect();
    let (mut behind, mut above) = (0, 0);
    for (&s, x) in read {
        let Some((&rel, own)) = x.faces.iter().next() else { continue };
        let same = |f: &&Face| (f.fid, f.value, f.tag, &f.name) == (own.fid, own.value, own.tag, &own.name);
        let Some((&at, _)) = faces.range(s..).find(|(_, f)| same(f)) else { continue };
        // the last record at or before the face
        let Some((_, &here)) = numbers.range(..=at).next_back() else { continue };
        let low = here - rel + behind;
        let start = match x.start(classes, above, &known).filter(|n| (low..low + 6).contains(n)) {
            Some(n) => n,
            None => {
                let votes = |n: i64| wanted.iter().filter(|w| x.faces.contains_key(&(**w - n))).count();
                // the most votes; of equals the smallest number
                let best = (low..low + 6).rev().max_by_key(|&n| votes(n)).unwrap();
                if votes(best) == 0 {
                    continue;
                }
                best
            }
        };
        above = start + x.lists.last().copied().unwrap_or(0);
        behind = start + rel - here;
        known.extend(x.faces.iter().map(|(n, f)| (start + n, f.clone())));
    }
    known
}

/// The edges of each round, by where it starts: (side, side, end, end). Only in a file that names
/// faces by number, and only for rounds read whole. `spans`: each round's start and end; `tags`:
/// the classes by tag; `records`: the stream's records numbered plainly.
/// Numbers still unnamed that lie close together name faces written together, whose record
/// numbers are all off by one amount there. Where exactly one such amount puts every one of three or
/// more of them on a face written before the selections that use them, they are those faces.
fn by_run(read: &BTreeMap<usize, Selection>, faces: &BTreeMap<usize, Face>, records: &[Record], known: &mut HashMap<i64, Face>) {
    let number: HashMap<usize, i64> = records.iter().map(|r| (r.offset, r.number)).collect();
    let at: HashMap<i64, (usize, &Face)> = faces.iter().filter_map(|(&o, f)| Some((*number.get(&o)?, (o, f)))).collect();
    let mut used: BTreeMap<i64, usize> = BTreeMap::new();
    for (&s, x) in read {
        for w in x.words.iter().flatten() {
            if let Word::Number(v) = w {
                if *v != 0 && !known.contains_key(v) {
                    used.entry(*v).or_insert(s); // the selections come in order: the first use
                }
            }
        }
    }
    let mut groups: Vec<Vec<i64>> = Vec::new();
    for &w in used.keys() {
        match groups.last_mut() {
            Some(g) if w - g[g.len() - 1] <= RUN_GAP => g.push(w),
            _ => groups.push(vec![w]),
        }
    }
    for g in groups.iter().filter(|g| g.len() >= 3) {
        let fits: Vec<i64> = (-RUN_DRIFT..=RUN_DRIFT).filter(|d| g.iter().all(|w| at.get(&(w + d)).is_some_and(|x| x.0 < used[w]))).collect();
        if let [d] = fits[..] {
            known.extend(g.iter().map(|w| (*w, at[&(w + d)].1.clone())));
        }
    }
}

pub fn edges(b: &[u8], spans: &[(usize, usize)], fids: &HashSet<u32>, tags: &Tags, records: impl FnOnce() -> Vec<Record>) -> HashMap<usize, Vec<[FaceRef; 4]>> {
    let read: BTreeMap<usize, Selection> = spans.iter().filter_map(|&(s, e)| Some((s, Selection::read(b, s, e, fids)?))).collect();
    if !read.values().any(|x| x.numbered) {
        return HashMap::new();
    }
    let mut known: HashMap<i64, Face> = HashMap::new();
    // a face written with a save record: the next new number of such a record is that one's
    let (mut seen, mut last, mut higher) = (HashSet::new(), None::<Face>, HashSet::new());
    let all = faces(b, 0, b.len(), fids);
    for f in all.values().cloned() {
        if f.value > 1 {
            higher.insert(f.tag);
        }
        if f.save_here.is_some() {
            last = Some(f);
        } else if seen.insert(f.save) {
            if let Some(l) = last.take() {
                known.entry(f.save - (l.save_here.unwrap() - l.number)).or_insert(l);
            }
        }
    }
    let mut by_tag: Vec<(&u32, &String)> = tags.iter().collect();
    by_tag.sort();
    let classes: HashMap<&str, i64> = by_tag.into_iter().map(|(t, name)| (name.as_str(), (t & 0x7fff) as i64)).collect();
    let mut above = 0;
    for x in read.values() {
        if let Some(start) = x.start(&classes, above, &HashMap::new()) {
            above = start + x.lists[x.lists.len() - 1];
            known.extend(x.faces.iter().map(|(n, f)| (start + n, f.clone())));
        }
    }
    let as_ref = |f: &Face| {
        let name = f.name.as_deref().or_else(|| tags.get(&f.tag?).map(String::as_str)).unwrap_or("");
        let end = f.ended && f.value < 2 && !name.contains("Skt") && !higher.contains(&f.tag);
        FaceRef { side: !end, fid: f.fid, v: f.value }
    };
    let take = |known: &HashMap<i64, Face>| -> HashMap<usize, Vec<[FaceRef; 4]>> {
        read.iter().filter_map(|(s, x)| {
            let quads = x.words.iter().map(|words| {
                let mut q = [FaceRef { side: true, fid: 0, v: 0 }; 4];
                for (to, w) in q.iter_mut().zip(words) {
                    *to = as_ref(match w { Word::Here(n) => x.faces.get(n)?, Word::Number(v) => known.get(v)? });
                }
                (q[0] != q[1]).then_some(q)
            }).collect::<Option<Vec<_>>>()?;
            Some((*s, quads))
        }).collect()
    };
    // the edges of a selection in which one number names nothing: those with both sides known, when
    // that is at least three in four of them. An unknown end face is given as a side.
    let partial = |x: &Selection, known: &HashMap<i64, Face>| -> Option<Vec<[FaceRef; 4]>> {
        let missing: BTreeSet<i64> = x.words.iter().flatten().filter_map(|w| match w {
            Word::Number(v) if !known.contains_key(v) => Some(*v),
            _ => None,
        }).collect();
        if missing.len() != 1 {
            return None;
        }
        let at = |w: &Word| match w {
            Word::Here(n) => x.faces.get(n).map(&as_ref),
            Word::Number(v) => known.get(v).map(&as_ref),
        };
        let quads: Vec<[FaceRef; 4]> = x.words.iter().filter_map(|w| {
            let (a, b) = (at(&w[0])?, at(&w[1])?);
            (a != b).then(|| [a, b, at(&w[2]).unwrap_or(a), at(&w[3]).unwrap_or(a)])
        }).collect();
        (4 * quads.len() >= 3 * x.words.len()).then_some(quads)
    };
    let mut out = take(&known);
    if out.len() < read.len() {
        let records = records();
        by_run(&read, &all, &records, &mut known);
        out = take(&known);
        if out.len() == read.len() {
            return out;
        }
        // the reading that gets more of the rounds decides where the two differ
        let numbered = by_records(&read, &all, &records, &classes);
        let mut other = take(&numbered);
        if other.len() > out.len() {
            out.extend(other);
        } else {
            other.extend(out);
            out = other;
        }
        for (s, x) in &read {
            if out.contains_key(s) {
                continue;
            }
            let (plain, records) = (partial(x, &known), partial(x, &numbered));
            // of equals the plain numbering's
            if let Some(q) = records.into_iter().chain(plain).max_by_key(Vec::len) {
                out.insert(*s, q);
            }
        }
    }
    out
}

/// A chamfer's distance (m) as its dimension shows it, for one whose size is not under its name D1:
/// the one value shown (its two copies may differ in the last digits) for which `listed(mm)` says
/// that KeyWords lists it. None for several.
pub fn shown_distance(b: &[u8], s: usize, e: usize, listed: impl Fn(f64) -> bool) -> Option<f64> {
    let b = b.get(s..e.min(b.len()))?;
    let mut found: Option<f64> = None;
    for w in b.windows(36).filter(|w| w[..4] == [0xff; 4] && w[12..20] == [8, 0, 0, 0, 16, 0, 0, 0]) {
        let (v, again) = (f64::from_le_bytes(w[4..12].try_into().ok()?), f64::from_le_bytes(w[28..36].try_into().ok()?));
        if 1e-7 < again && again < 10.0 && (v - again).abs() <= 1e-9 * again && listed(again * 1000.0) {
            if found.is_some_and(|x| (x - again).abs() > 1e-9 * again) {
                return None;
            }
            found = found.or(Some(again));
        }
    }
    found
}

/// The radius (m) as its dimension shows it, for one whose size has another name than D1 or is
/// another dimension's. None where the feature shows no radius, or several values.
pub fn shown_radius(b: &[u8], s: usize, e: usize) -> Option<f64> {
    find_in(b, &[0xff, 0xfe, 0xff, 1, b'R', 0], s, e)?;
    let b = b.get(s..e.min(b.len()))?;
    let mut value: Option<f64> = None;
    let mut i = 0;
    while i + 36 <= b.len() {
        if b[i..i + 4] == [0xff; 4] && b[i + 12..i + 20] == [8, 0, 0, 0, 16, 0, 0, 0] && b[i + 4..i + 12] == b[i + 28..i + 36] {
            let v = f64::from_le_bytes(b[i + 4..i + 12].try_into().ok()?);
            if value.is_some_and(|x| x != v) {
                return None;
            }
            value = Some(v);
            i += 36;
        } else {
            i += 1;
        }
    }
    value.filter(|v| 1e-7 < *v && *v < 10.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    type Named = (u16, u32, u32); // class tag, feature, number
    const SIDE: u16 = 0x80b9;
    const END: u16 = 0x80c2;
    const ROUND: u16 = 0x8328;
    const A: Named = (SIDE, 26, 1);
    const B: Named = (SIDE, 26, 2);
    const C: Named = (SIDE, 26, 3);
    const D: Named = (SIDE, 26, 4);
    const TOP: Named = (END, 26, 1);
    const BOTTOM: Named = (END, 26, 0);

    /// Writes objects as such a file does: in full once, then by number.
    struct Writer {
        b: Vec<u8>,
        n: u16,
        at: HashMap<Named, u16>,
        record: Option<u16>,
        /// As records kept from an older save are written.
        older: bool,
    }

    impl Writer {
        fn new(start: u16) -> Writer {
            Writer { b: vec![], n: start, at: HashMap::new(), record: None, older: false }
        }
        fn u16(&mut self, v: u16) {
            self.b.extend(v.to_le_bytes());
        }
        fn tag(&mut self, t: u16) -> u16 {
            self.u16(t);
            self.n += 1;
            self.n - 1
        }
        fn text(&mut self, s: &str) {
            self.b.extend([0xff, 0xfe, 0xff, s.len() as u8]);
            s.encode_utf16().for_each(|c| self.u16(c));
        }
        fn body(&mut self, f: Named) {
            self.b.extend(f.1.to_le_bytes());
            self.b.extend([0x40, 0x1a, 0x0a, 0x35]);
            self.b.extend(f.2.to_le_bytes());
            if f.0 == END {
                self.b.extend([if self.older { 0xfe } else { 0xff }, 0xff, 0xff, 0xff]);
            }
        }
        fn face(&mut self, f: Named) {
            if let Some(&n) = self.at.get(&f) {
                return self.u16(n);
            }
            let n = self.tag(f.0);
            self.at.insert(f, n);
            self.u16(0);
            self.tag(0x80bb);
            if let Some(r) = self.record {
                self.u16(r);
            } else {
                // the save record is written with the first face
                self.record = Some(self.tag(0x80bd));
                for s in ["folder", "part"] {
                    self.tag(0x80bf);
                    self.text(s);
                }
                self.b.extend([2, 0, 0, 0x11, 0x22, 0x33, 0x34]);
                self.text("");
                self.text("");
                self.b.extend([0, 0x11, 0x22, 0x33, 0x34, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0]);
                self.b.resize(self.b.len() + 5 * self.older as usize, 0);
                self.text("");
                self.b.extend([0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0, 0x11, 0x22, 0x33, 0x34]);
            }
            self.body(f);
        }
        /// One round; returns where it starts and ends. `name`: its class is written with it.
        fn round(&mut self, own: u32, edges: &[[Named; 4]], name: Option<&str>) -> (usize, usize) {
            let s = self.b.len();
            self.b.extend([1, 2, 3, 4]);
            let mut tag = ROUND;
            for k in 1..=edges.len() as u32 {
                if let (Some(name), 1) = (name, k) {
                    self.b.extend([0xff, 0xff, 1, 0, name.len() as u8, 0]);
                    self.b.extend(name.as_bytes());
                    tag = 0x8000 | self.n;
                    self.at.insert((ROUND, own, k), self.n + 1);
                    self.n += 2;
                    self.u16(0);
                    self.tag(0x80bb);
                    self.u16(self.record.unwrap());
                    self.body((tag, own, k));
                } else {
                    self.face((tag, own, k));
                    let n = self.at[&(tag, own, k)];
                    self.at.insert((ROUND, own, k), n);
                }
            }
            self.u16(edges.len() as u16);
            let mut lists = vec![];
            for quad in edges {
                lists.push(self.tag(0x82d1));
                self.b.extend([1, 0, 0, 0, 0, 0, 0, 0, 4, 0, 0, 0, 0, 2, 0, 0, 0x9c, 4, 0, 0]);
                self.b.extend([0x7d, 0xc3, 0x94, 0x25, 0xad, 0x49, 0xb2, 0x54].repeat(2));
                self.b.extend([0, 0]);
                quad.iter().for_each(|&f| self.face(f));
                self.b.extend([0; 8]);
                if self.older {
                    self.b.extend([0xf0, 0x0a, 0, 0, 0, 0, 0, 0]);
                }
            }
            self.tag(0x8157);
            self.u16(edges.len() as u16);
            for number in lists.into_iter().rev() {
                self.tag(0x8331);
                self.tag(0x812c);
                self.b.extend([0xcf, 1, 0, 0, 0, 0, 0, 0x66]);
                self.b.extend([0; 20]);
                self.b.extend([0xff; 16]);
                self.b.extend([0; 9]);
                self.u16(number);
                self.b.extend([0; 60]);
            }
            (s, self.b.len())
        }
    }

    fn tags() -> Tags {
        [(0x80b9, "moFromSktEntSurfIdRep_c"), (0x80c2, "moEndFaceSurfIdRep_c"), (0x8328, "moFilletSurfIdRep_c")]
            .map(|(t, n)| (t, n.to_string())).into()
    }

    fn plain(edges: &[[Named; 4]]) -> Vec<[FaceRef; 4]> {
        edges.iter().map(|q| q.map(|(t, fid, v)| FaceRef { side: t != END, fid, v })).collect()
    }

    #[test]
    fn every_edge_of_a_chain_of_rounds_is_read() {
        let mut w = Writer::new(700);
        let first = [[TOP, A, B, D], [A, B, TOP, BOTTOM], [BOTTOM, A, B, D]];
        let second = [[TOP, C, B, D], [(ROUND, 28, 1), C, TOP, TOP], [C, D, TOP, BOTTOM]];
        let closed = [[TOP, (SIDE, 30, 1), (SIDE, 30, 1), (SIDE, 30, 1)]];
        let spans = [w.round(28, &first, None), w.round(31, &second, None), w.round(33, &closed, None)];
        let got = edges(&w.b, &spans, &[26, 28, 30, 31, 33].into(), &tags(), Vec::new);
        assert_eq!(got.get(&spans[0].0), Some(&plain(&first)));
        assert_eq!(got.get(&spans[1].0), Some(&plain(&second)));
        assert_eq!(got.get(&spans[2].0), Some(&plain(&closed)));
    }

    #[test]
    fn a_longer_save_record_another_end_mark_and_longer_lists_are_read() {
        let mut w = Writer::new(700);
        w.older = true;
        let first = [[TOP, A, B, D], [A, B, TOP, BOTTOM], [BOTTOM, A, B, D]];
        let second = [[TOP, C, B, D], [C, D, TOP, BOTTOM]];
        let spans = [w.round(28, &first, None), w.round(31, &second, None)];
        let got = edges(&w.b, &spans, &[26, 28, 31].into(), &tags(), Vec::new);
        assert_eq!(got.get(&spans[0].0), Some(&plain(&first)));
        assert_eq!(got.get(&spans[1].0), Some(&plain(&second)));
    }

    #[test]
    fn faces_first_written_outside_a_round_are_numbered_by_the_records() {
        let mut w = Writer::new(700);
        let record = |offset, number| Record { offset, number, cls: String::new(), new_class: false };
        let mut records = vec![];
        for f in [A, B, TOP, BOTTOM] {
            // written by the feature that made them
            records.push(record(w.b.len(), w.n as i64));
            w.face(f);
        }
        let around = [[A, B, TOP, BOTTOM], [B, A, TOP, BOTTOM]];
        let span = w.round(28, &around, None);
        records.push(record(span.0, w.at[&(ROUND, 28, 1)] as i64));
        let got = edges(&w.b, &[span], &[26, 28].into(), &tags(), || records);
        assert_eq!(got.get(&span.0), Some(&plain(&around)));
    }

    #[test]
    fn a_class_written_with_the_first_face_gives_the_number() {
        let mut w = Writer::new(300);
        let before = w.round(27, &[[A, B, TOP, BOTTOM]], None);
        let two = [[A, C, TOP, BOTTOM], [B, C, TOP, BOTTOM]];
        let span = w.round(28, &two, Some("moFilletSurfIdRep_c"));
        // the count of the classes can be off in an old file: the tag of the next face is not
        let mut t = tags();
        t.remove(&0x8328);
        t.insert(0x8111, "moFilletSurfIdRep_c".into());
        let got = edges(&w.b, &[before, span], &[26, 27, 28].into(), &t, Vec::new);
        assert_eq!(got.get(&span.0), Some(&plain(&two)));
    }

    #[test]
    fn a_number_that_names_no_known_face_leaves_the_round_unread() {
        let mut w = Writer::new(700);
        w.round(28, &[[A, B, TOP, BOTTOM]], None);
        let cut = w.b.len();
        let (s, e) = w.round(31, &[[A, C, TOP, BOTTOM]], None);
        assert!(edges(&w.b[cut..], &[(s - cut, e - cut)], &[26, 28, 31].into(), &tags(), Vec::new).is_empty());
    }

    #[test]
    fn one_number_that_names_nothing_costs_only_the_edges_with_it_as_a_side() {
        let e: Named = (SIDE, 99, 5); // a face of no feature of the tree: no reader finds it
        let read = |last: &[[Named; 4]]| {
            let mut w = Writer::new(700);
            let first = w.round(28, &[[A, B, TOP, BOTTOM], [C, D, TOP, BOTTOM]], None);
            w.face(e);
            let span = w.round(31, last, None);
            edges(&w.b, &[first, span], &[26, 28, 31].into(), &tags(), Vec::new).remove(&span.0)
        };
        let got = read(&[[A, B, e, TOP], [B, C, TOP, BOTTOM], [C, D, TOP, BOTTOM], [A, e, TOP, BOTTOM]]);
        // an unknown face at an end is given as a side; the edge with it as a side is left out
        assert_eq!(got, Some(plain(&[[A, B, A, TOP], [B, C, TOP, BOTTOM], [C, D, TOP, BOTTOM]])));
        // two edges in four without their sides leave the round unread
        assert_eq!(read(&[[A, B, TOP, BOTTOM], [B, C, TOP, BOTTOM], [A, e, TOP, BOTTOM], [e, C, TOP, BOTTOM]]), None);
    }

    #[test]
    fn a_file_that_writes_every_face_in_full_is_left_to_the_other_reader() {
        let mut w = Writer::new(700);
        let span = w.round(28, &[[A, B, TOP, BOTTOM]], None);
        assert!(edges(&w.b, &[span], &[26, 28].into(), &tags(), Vec::new).is_empty());
    }

    #[test]
    fn the_distance_its_dimension_shows() {
        let shown = |values: &[(f64, f64)]| {
            let mut b = vec![0; 50];
            for (v, w) in values {
                b.extend([0xff; 4]);
                b.extend(v.to_le_bytes());
                b.extend([8, 0, 0, 0, 16, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0]);
                b.extend(w.to_le_bytes());
                b.extend([0; 12]);
            }
            shown_distance(&b, 0, b.len(), |mm| (mm - 0.5).abs() < 0.05)
        };
        assert_eq!(shown(&[(0.0005000000000000001, 0.0005)]), Some(0.0005));
        // another dimension's value beside it; two that could both be meant; none listed
        assert_eq!(shown(&[(0.02, 0.02), (0.0005, 0.0005), (0.0005, 0.0005)]), Some(0.0005));
        assert_eq!(shown(&[(0.0005, 0.0005), (0.00052, 0.00052)]), None);
        assert_eq!(shown(&[(0.02, 0.02)]), None);
        assert_eq!(shown(&[(0.0005, 0.0006)]), None);
    }

    #[test]
    fn the_radius_its_dimension_shows() {
        let shown = |values: &[f64], mark: bool| {
            let mut b = vec![0; 20];
            if mark {
                b.extend([0xff, 0xfe, 0xff, 1, b'R', 0]);
            }
            b.extend([0; 30]);
            for v in values {
                b.extend([0xff; 4]);
                b.extend(v.to_le_bytes());
                b.extend([8, 0, 0, 0, 16, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0]);
                b.extend(v.to_le_bytes());
                b.extend([0; 12]);
            }
            shown_radius(&b, 0, b.len())
        };
        assert_eq!(shown(&[0.003], true), Some(0.003));
        assert_eq!(shown(&[0.003, 0.003], true), Some(0.003));
        assert_eq!(shown(&[0.003, 0.004], true), None);
        assert_eq!(shown(&[], true), None);
        assert_eq!(shown(&[0.003], false), None);
        assert_eq!(shown(&[-1.0], true), None);
    }
}
