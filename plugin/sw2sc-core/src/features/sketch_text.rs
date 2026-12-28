//! Stored sketch lettering. Contour samples are retained until placement and
//! editable text can be verified against the source and target solids.

use memchr::memmem;
use std::collections::HashMap;

#[derive(Clone, Debug)]
pub struct Segment {
    pub kind: u32,
    pub points: Vec<[f64; 3]>,
}

#[derive(Clone, Debug)]
pub struct Text {
    pub words: String,
    pub display_position: [f64; 3],
    pub mode: u32,
    pub font: Option<String>,
    pub height: Option<f64>,
    pub size_hint: Option<u32>,
    pub contours: Vec<Vec<Segment>>,
}

fn bytes<const N: usize>(b: &[u8], p: usize) -> Option<[u8; N]> {
    b.get(p..p.checked_add(N)?)?.try_into().ok()
}

fn u16_at(b: &[u8], p: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes(b, p)?))
}

fn u32_at(b: &[u8], p: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes(b, p)?))
}

fn f64_at(b: &[u8], p: usize) -> Option<f64> {
    let x = f64::from_le_bytes(bytes(b, p)?);
    x.is_finite().then_some(x)
}

fn string(b: &[u8], mut p: usize) -> Option<(String, usize)> {
    if bytes::<3>(b, p)? != [0xff, 0xfe, 0xff] {
        return None;
    }
    let mut n = *b.get(p + 3)? as usize;
    p += 4;
    if n == 255 {
        n = u16_at(b, p)? as usize;
        p += 2;
    }
    if n > 4096 {
        return None;
    }
    let raw = b.get(p..p + 2 * n)?;
    let words: Vec<_> = raw
        .chunks_exact(2)
        .map(|v| u16::from_le_bytes([v[0], v[1]]))
        .collect();
    Some((String::from_utf16(&words).ok()?, p + 2 * n))
}

/// Payloads of a class declaration or a reference to a previously declared class.
fn payloads(b: &[u8], tags: &HashMap<u32, String>, name: &str) -> Vec<(usize, usize)> {
    let needle = name.as_bytes();
    let mut out = Vec::new();
    for p in memmem::find_iter(b, needle) {
        if p >= 6
            && b[p - 6..p - 4] == [0xff, 0xff]
            && u16_at(b, p - 2) == Some(needle.len() as u16)
        {
            out.push((p - 6, p + needle.len()));
        }
    }
    for (&tag, cls) in tags {
        if cls != name || !(0x8000..0xffff).contains(&tag) {
            continue;
        }
        let needle = (tag as u16).to_le_bytes();
        out.extend(memmem::find_iter(b, &needle).map(|p| (p, p + 2)));
    }
    out.sort_unstable();
    out.dedup();
    out
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn contours(b: &[u8], mut p: usize) -> Option<Vec<Vec<Segment>>> {
    let n = u32_at(b, p)? as usize;
    p += 4;
    if !(1..=256).contains(&n) {
        return None;
    }
    let counts: Vec<_> = (0..n)
        .map(|i| u32_at(b, p + 4 * i).map(|v| v as usize))
        .collect::<Option<_>>()?;
    p += 4 * n;
    let k = counts.iter().try_fold(0usize, |a, &v| a.checked_add(v))?;
    if counts.contains(&0) || k > 4096 {
        return None;
    }
    let kinds: Vec<_> = (0..k)
        .map(|i| u32_at(b, p + 4 * i))
        .collect::<Option<_>>()?;
    p += 4 * k;
    let lengths: Vec<_> = (0..k)
        .map(|i| u32_at(b, p + 4 * i).map(|v| v as usize))
        .collect::<Option<_>>()?;
    p += 4 * k;
    if kinds
        .iter()
        .zip(&lengths)
        .any(|(&t, &n)| !matches!(t, 1 | 2) || (t == 1 && n != 2) || (t == 2 && n < 3))
        || lengths.iter().try_fold(0usize, |a, &v| a.checked_add(v))? > 65536
    {
        return None;
    }
    let mut segments = Vec::with_capacity(k);
    for (&kind, &n) in kinds.iter().zip(&lengths) {
        let mut points = Vec::with_capacity(n);
        for _ in 0..n {
            let q = [f64_at(b, p)?, f64_at(b, p + 8)?, f64_at(b, p + 16)?];
            p += 24;
            if q.iter().any(|x| x.abs() >= 1e6) || q[2].abs() > 1e-10 {
                return None;
            }
            points.push(q);
        }
        if distance(*points.first()?, *points.last()?) <= 1e-12 {
            return None;
        }
        segments.push(Segment { kind, points });
    }
    let mut out = Vec::with_capacity(n);
    let mut it = segments.into_iter();
    for count in counts {
        let loop_: Vec<_> = it.by_ref().take(count).collect();
        for i in 0..count {
            if distance(
                *loop_[i].points.last()?,
                *loop_[(i + 1) % count].points.first()?,
            ) > 1e-9
            {
                return None;
            }
        }
        out.push(loop_);
    }
    Some(out)
}

fn text(b: &[u8], p: usize, tags: &HashMap<u32, String>) -> Option<Text> {
    let (words, p) = string(b, p)?;
    if words.is_empty() {
        return None;
    }
    let position = [f64_at(b, p)?, f64_at(b, p + 8)?, f64_at(b, p + 16)?];
    if position.iter().any(|x| x.abs() >= 1e6) {
        return None;
    }
    let mode = u32_at(b, p + 24)?;
    let mut p = p + 28;
    let (font, height, size_hint) = match mode {
        1 => {
            let tag = u16_at(b, p)? as u32;
            let start = if tag == 0xffff {
                let name = b"utCharFormat_c";
                let end = p + 6 + name.len();
                if u16_at(b, p + 4)? as usize != name.len() || b.get(p + 6..end)? != name {
                    return None;
                }
                end
            } else if (0x8000..0xffff).contains(&tag) && tags.get(&tag).is_none_or(|v| v == "utCharFormat_c") {
                p + 2
            } else {
                return None;
            };
            let (font, end) = string(b, start)?;
            let h = f64_at(b, end)?;
            let hint = u32_at(b, end + 8)?;
            p = end + 100;
            (Some(font), (h > 0.0).then_some(h), Some(hint))
        }
        3 => {
            if u16_at(b, p)? != 0 || u32_at(b, p + 2)? != 2 {
                return None;
            }
            for i in 0..4 {
                f64_at(b, p + 6 + 8 * i)?;
            }
            p += 38;
            (None, None, None)
        }
        _ => return None,
    };
    Some(Text {
        words,
        display_position: position,
        mode,
        font,
        height,
        size_hint,
        contours: contours(b, p)?,
    })
}

/// Return whether a text handle exists and any records whose contours could be read.
pub fn read(b: &[u8], tags: &HashMap<u32, String>, start: usize, end: usize) -> (bool, Vec<Text>) {
    let Some(b) = b.get(start..end.min(b.len())) else {
        return (false, Vec::new());
    };
    let handles: Vec<_> = payloads(b, tags, "sgTextHandle")
        .into_iter()
        .filter(|&(_, p)| b.get(p..p + 6) == Some(&[0, 0, 0xff, 0xff, 0xff, 0xff]))
        .collect();
    if handles.is_empty() {
        return (false, Vec::new());
    }
    let texts = payloads(b, tags, "moDimText_c")
        .into_iter()
        .filter(|&(p, _)| handles.iter().any(|&(h, _)| p > h && p - h < 4096))
        .filter_map(|(_, p)| text(b, p, tags))
        .collect();
    (true, texts)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(name: &str) -> Vec<u8> {
        let mut b = vec![0xff, 0xff, 1, 0];
        b.extend((name.len() as u16).to_le_bytes());
        b.extend(name.as_bytes());
        b
    }

    fn wide(s: &str) -> Vec<u8> {
        let mut b = vec![0xff, 0xfe, 0xff, s.encode_utf16().count() as u8];
        for c in s.encode_utf16() {
            b.extend(c.to_le_bytes());
        }
        b
    }

    fn record(mode: u32, broken: bool) -> Vec<u8> {
        let mut b = header("sgTextHandle");
        b.extend([0, 0, 0xff, 0xff, 0xff, 0xff]);
        b.extend([0; 16]);
        b.extend(header("moDimText_c"));
        b.extend(wide("R"));
        for f in [1.0f64, 2.0, 0.0] {
            b.extend(f.to_le_bytes());
        }
        b.extend(mode.to_le_bytes());
        if mode == 1 {
            b.extend(0x8010u16.to_le_bytes());
            b.extend(wide("Example font"));
            b.extend(0.008f64.to_le_bytes());
            b.extend(0u32.to_le_bytes());
            b.extend([0; 88]);
        } else {
            b.extend(0u16.to_le_bytes());
            b.extend(2u32.to_le_bytes());
            for f in [0.0f64, 0.0, 0.0, 1.0] {
                b.extend(f.to_le_bytes());
            }
        }
        for n in [1u32, 2, 1, 2, 2, 3] {
            b.extend(n.to_le_bytes());
        }
        let pts = [
            [0., 0., 0.],
            [1., 0., 0.],
            [1., 0., 0.],
            [0.5, 1., 0.],
            [0., if broken { 1. } else { 0. }, 0.],
        ];
        for p in pts {
            for f in p {
                b.extend(f64::to_le_bytes(f));
            }
        }
        b
    }

    #[test]
    fn reads_stored_contours_and_path_layout() {
        let tags = HashMap::from([(0x8010, "utCharFormat_c".to_string())]);
        for mode in [1, 3] {
            let b = record(mode, false);
            let (found, texts) = read(&b, &tags, 0, b.len());
            assert!(found && texts.len() == 1);
            let t = &texts[0];
            assert_eq!(t.words, "R");
            assert_eq!(t.display_position, [1., 2., 0.]);
            assert_eq!(t.mode, mode);
            assert_eq!(
                t.contours[0].iter().map(|s| s.kind).collect::<Vec<_>>(),
                [1, 2]
            );
            assert_eq!(
                t.contours[0][1].points.last(),
                t.contours[0][0].points.first()
            );
            assert_eq!(t.height, (mode == 1).then_some(0.008));
            assert_eq!(t.font.as_deref(), (mode == 1).then_some("Example font"));
        }
    }

    #[test]
    fn rejects_incomplete_or_open_contours() {
        let tags = HashMap::from([(0x8010, "utCharFormat_c".to_string())]);
        let b = record(1, true);
        let (found, texts) = read(&b, &tags, 0, b.len());
        assert!(found && texts.is_empty());
        let b = record(1, false);
        let (found, texts) = read(&b, &tags, 0, b.len() - 1);
        assert!(found && texts.is_empty());
        let wrong = HashMap::from([(0x8010, "some_other_class".to_string())]);
        assert!(read(&b, &wrong, 0, b.len()).1.is_empty());
        assert!(!read(&b, &tags, 0, 3).0);
    }

    #[test]
    fn reads_font_declared_at_the_start_of_the_format_record() {
        let mut b = record(1, false);
        let tag = 0x8010u16.to_le_bytes();
        let p = memmem::find(&b, &tag).unwrap();
        b.splice(p..p + 2, header("utCharFormat_c"));
        let (found, texts) = read(&b, &HashMap::new(), 0, b.len());
        assert!(found && texts.len() == 1);
        assert_eq!(texts[0].font.as_deref(), Some("Example font"));
        assert_eq!(texts[0].height, Some(0.008));
    }

    #[test]
    fn reads_class_references() {
        let mut b = record(1, false);
        for (name, tag) in [("sgTextHandle", 0x8011u16), ("moDimText_c", 0x8012)] {
            let h = header(name);
            let p = b.windows(h.len()).position(|v| v == h).unwrap();
            b.splice(p..p + h.len(), tag.to_le_bytes());
        }
        let tags = HashMap::from([
            (0x8010, "utCharFormat_c".to_string()),
            (0x8011, "sgTextHandle".to_string()),
            (0x8012, "moDimText_c".to_string()),
        ]);
        let (found, texts) = read(&b, &tags, 0, b.len());
        assert!(found && texts.len() == 1);
    }
}
