//! Combined bodies: the operation and which bodies it takes, read from the combine's own record
//! (as the Python `combines.py`). See docs/clean-room.md, "Whole-body mirrors and combines".

use super::{find_in, u32_at};

/// From the end of the feature's name to the list of its bodies; the second in old files.
const HEADERS: [usize; 2] = [153, 141];
const TRAILER: [u8; 8] = [0xc7, 0xcf, 0xff, 0xff, 0, 0, 0, 0];

/// (operation, the numbers of its bodies with the main one first, or none).
pub fn read_combine(b: &[u8], start: usize, end: usize) -> (Option<&'static str>, Vec<u32>) {
    let end = end.min(b.len());
    if start >= end { return (None, vec![]); }
    (operation(&b[start..end]), bodies(&b[start..end]))
}

fn operation(b: &[u8]) -> Option<&'static str> {
    let at = b.windows(TRAILER.len()).rposition(|w| w == TRAILER)? + TRAILER.len();
    let word = |k: usize| (at + k + 4 <= b.len()).then(|| u32_at(b, at + k));
    // older ones keep no counter to find the operation by
    if !(9000..100000).contains(&word(0)?) { return None; }
    let mut k = if word(12)? != 0 { 12 } else { 16 };
    if word(k)? == u32::MAX { k += 4; }
    if word(k)? == 0 || word(k + 4)? != 0 { return None; }
    match word(k + 8)? {
        0 => Some("join"),
        1 => Some("cut"),
        _ => None, // no other number has been seen
    }
}

fn bodies(b: &[u8]) -> Vec<u32> {
    let Some(name) = find_in(b, &[0xff, 0xfe, 0xff], 0, b.len()) else { return vec![] };
    if name + 4 > b.len() { return vec![]; }
    let past = name + 4 + 2 * b[name + 3] as usize;
    let u16_at = |k: usize| u16::from_le_bytes([b[k], b[k + 1]]) as usize;
    for h in HEADERS.map(|skip| past + skip) {
        if h + 14 > b.len() { continue; }
        let n = u16_at(h + 12);
        if u32_at(b, h) != 1 || u16_at(h + 4) != 1 || u32_at(b, h + 8) != 1 || !(2..=1000).contains(&n)
            || h + 14 + 2 * n > b.len() { continue; }
        // a body: its number, twice
        let got: Vec<u32> = (h + 14 + 2 * n..b.len().saturating_sub(15))
            .filter(|&k| b[k] >= 0x80 && b[k + 1] == 2 && b[k + 2..k + 8].iter().all(|&x| x == 0)
                && b[k + 8..k + 12] == b[k + 12..k + 16])
            .map(|k| u32_at(b, k + 8)).filter(|x| (1..0x10000).contains(x)).collect();
        let distinct: std::collections::BTreeSet<_> = got.iter().collect();
        return if got.len() == n && distinct.len() == n { got } else { vec![] };
    }
    vec![]
}

/// Why a combine is left out.
pub fn reason(operation: Option<&str>, bodies: &[u32]) -> String {
    match operation {
        None => "combine: its operation isn't read".into(),
        Some(_) if bodies.is_empty() => "combine: its main and tool bodies aren't read".into(),
        Some(o) => format!("combine: {o} of {} bodies, not matched to the bodies of the design yet", bodies.len()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A combine of the given bodies, with its operation's number.
    fn record(bodies: &[u32], code: u32, guard: bool) -> Vec<u8> {
        let mut b = vec![0xff, 0xfe, 0xff, 1, b'C', 0];
        b.extend([0; 153]);
        b.extend([1, 0, 0, 0, 1, 0, 0x11, 0x81, 1, 0, 0, 0]);
        b.extend((bodies.len() as u16).to_le_bytes());
        for _ in bodies { b.extend([0x12, 0x81]); }
        for x in bodies {
            b.extend([0x2e, 0x80, 2, 0, 0, 0, 0, 0, 0]);
            b.extend([x.to_le_bytes(), x.to_le_bytes()].concat());
            b.extend([0; 20]);
        }
        b.extend(TRAILER);
        b.extend(18000u32.to_le_bytes());
        b.extend([0; 12]);
        if guard { b.extend([0xff; 4]); }
        for w in [77, 0, code] { b.extend(u32::to_le_bytes(w)); }
        b
    }

    #[test]
    fn a_combine_keeps_its_operation_and_its_main_body_first() {
        for guard in [false, true] {
            let b = record(&[108, 114, 110], 0, guard);
            assert_eq!(read_combine(&b, 0, b.len()), (Some("join"), vec![108, 114, 110]));
            let b = record(&[116, 118], 1, guard);
            assert_eq!(read_combine(&b, 0, b.len()), (Some("cut"), vec![116, 118]));
            let b = record(&[116, 118], 2, guard);
            assert_eq!(read_combine(&b, 0, b.len()).0, None);
        }
        // a body missing: none is named
        let mut b = record(&[116, 118], 1, false);
        let at = b.windows(4).position(|w| w == 118u32.to_le_bytes()).unwrap();
        b[at] = 119;
        assert_eq!(read_combine(&b, 0, b.len()), (Some("cut"), vec![]));
        for end in 0..b.len() { read_combine(&b, 0, end); }
    }
}
