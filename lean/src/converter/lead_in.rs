//! src/main/converter/leadIn.js: frames before a Tesla clip's first keyframe
//! (held by the encoder with tpad), and giving the encode the original's own
//! sample timing, one sample for one sample, proven after the rewrite.

use super::error::{CError, CResult};
use super::frame_num::{undecodable_frames, Undecodable};
use super::mp4w::{self, be32, serialized_header_size, Sample, Tree, ROOT};
use std::collections::HashMap;

const UINT32_MAX: u64 = 0xffff_ffff;

fn e(code: &str, m: impl Into<String>) -> CError {
    CError::new(code, m)
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeadIn {
    /// None: unknown (unreadable, no samples, no keyframe)
    pub frames: Option<usize>,
    pub hold: usize,
    pub sync_sample_index: Option<usize>,
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timescale: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ticks: Option<Vec<u64>>,
}

impl LeadIn {
    fn none() -> LeadIn {
        LeadIn { frames: Some(0), hold: 0, sync_sample_index: Some(0), reason: None, timescale: None, duration_ticks: None }
    }
    fn unknown(reason: &str) -> LeadIn {
        LeadIn { frames: None, hold: 0, sync_sample_index: None, reason: Some(reason.into()), timescale: None, duration_ticks: None }
    }
}

pub(super) fn sync_sample_numbers(tree: &Tree, stbl: usize) -> CResult<Option<Vec<u32>>> {
    let t = tree.children_of(stbl, b"stss");
    if t.is_empty() {
        return Ok(None);
    }
    if t.len() > 1 {
        return Err(e("INVALID_MP4", "Duplicate stss boxes"));
    }
    let p = tree.payload(t[0])?;
    if p.len() < 8 || p[0] != 0 {
        return Err(e("UNSUPPORTED_CONTAINER", "Unsupported stss box"));
    }
    let count = be32(p, 4) as usize;
    if p.len() < 8 + count * 4 {
        return Err(e("INVALID_MP4", "Truncated stss table"));
    }
    Ok(Some((0..count).map(|i| be32(p, 8 + i * 4)).collect()))
}

/// describeLeadIn(buffer, track, samples, timescale)
pub fn describe(tree: &Tree, track: usize, samples: &[Sample], timescale: u32) -> LeadIn {
    let sync = match mp4w::sample_table(tree, track).and_then(|stbl| sync_sample_numbers(tree, stbl)) {
        Ok(s) => s,
        Err(_) => return LeadIn::unknown("unreadable"),
    };
    if samples.is_empty() {
        return LeadIn::unknown("no-samples");
    }
    let Some(sync) = sync else { return LeadIn::none() };
    let idx: Vec<usize> = sync.iter().filter(|&&n| n >= 1 && n as usize <= samples.len()).map(|&n| n as usize - 1).collect();
    if idx.is_empty() {
        return LeadIn::unknown("no-keyframe");
    }
    let first = *idx.iter().min().unwrap();
    if first == 0 {
        return LeadIn::none();
    }
    let tail = if samples.last().unwrap().duration == 0 { 1 } else { 0 };
    let real = samples.len() - tail;
    let mut r = LeadIn { frames: Some(first), sync_sample_index: Some(first), hold: 0, reason: None, timescale: None, duration_ticks: None };
    if first >= real {
        r.reason = Some("no-decodable-frame".into());
        return r;
    }
    // (a sample that lasts no time before the last one starts the next at
    // its own time: frame_num::Undecodable leaves it out, with its time)
    for i in 1..samples.len() {
        let zero_before = i - 1 < real && samples[i - 1].duration == 0;
        if samples[i].pts < samples[i - 1].pts || (samples[i].pts == samples[i - 1].pts && !zero_before) {
            r.reason = Some("reordered".into());
            return r;
        }
    }
    let mut ticks = Vec::with_capacity(real);
    for (i, s) in samples[..real].iter().enumerate() {
        if s.duration < 0 || (s.duration == 0 && i == 0) || s.duration as u64 > UINT32_MAX {
            r.reason = Some("timing".into());
            return r;
        }
        ticks.push(s.duration as u64);
    }
    if samples[0].pts != 0 || timescale == 0 {
        r.reason = Some("timing".into());
        return r;
    }
    r.hold = first;
    r.timescale = Some(timescale);
    r.duration_ticks = Some(ticks);
    r
}

/// leadInHoldFrames(timeline)
pub fn hold_frames(lead_in: Option<&LeadIn>) -> usize {
    let Some(l) = lead_in else { return 0 };
    if l.hold == 0 {
        return 0;
    }
    match &l.duration_ticks {
        Some(t) if l.hold < t.len() => l.hold,
        _ => 0,
    }
}

/// The timing the encode takes (sourceTimingFor): (timescale, ticks), or None.
pub fn source_timing_for(lead_in: Option<&LeadIn>, undecodable: Option<&Undecodable>) -> Option<(u32, Vec<u64>)> {
    if undecodable_frames(undecodable) > 0 {
        let u = undecodable.unwrap();
        return match (&u.duration_ticks, u.timescale) {
            (Some(t), Some(ts)) => Some((ts, t.clone())),
            _ => None,
        };
    }
    if hold_frames(lead_in) > 0 {
        let l = lead_in.unwrap();
        return match (&l.duration_ticks, l.timescale) {
            // (never a frame that lasts no time: that one is left out, through
            // Undecodable, or the clip is refused)
            (Some(t), Some(ts)) if !t.contains(&0) => Some((ts, t.clone())),
            _ => None,
        };
    }
    None
}

/// The pictures the encode leaves out (its select filter), counted as the
/// decoder shows them: the original's zero-length frames before its last,
/// less the frames before the first keyframe (never decoded, held instead)
/// and the frames the decoder skips. Empty when there are none, or when the
/// clip's timing is not known (it is then refused by the verifier).
pub fn filtered_frames(lead_in: Option<&LeadIn>, undecodable: Option<&Undecodable>) -> Vec<usize> {
    if undecodable_frames(undecodable) == 0 {
        return vec![];
    }
    let u = undecodable.unwrap();
    let start = lead_in.and_then(|l| l.frames).unwrap_or(0);
    let mut out = Vec::with_capacity(u.zero_length.len());
    for &z in &u.zero_length {
        let skipped = u.samples.iter().filter(|&&s| s < z && !u.zero_length.contains(&s)).count();
        match z.checked_sub(start + skipped) {
            Some(n) => out.push(n),
            None => return vec![],
        }
    }
    out
}

fn stts_payload(durations: &[u64]) -> Vec<u8> {
    let mut entries: Vec<(u32, u64)> = Vec::new();
    for &d in durations {
        match entries.last_mut() {
            Some(l) if l.1 == d => l.0 += 1,
            _ => entries.push((1, d)),
        }
    }
    let mut p = vec![0u8; 8 + entries.len() * 8];
    p[4..8].copy_from_slice(&(entries.len() as u32).to_be_bytes());
    for (i, (c, v)) in entries.iter().enumerate() {
        p[8 + i * 8..12 + i * 8].copy_from_slice(&c.to_be_bytes());
        p[12 + i * 8..16 + i * 8].copy_from_slice(&(*v as u32).to_be_bytes());
    }
    p
}

fn timed_header_payload(tree: &Tree, node: usize, timescale: Option<u32>, duration: u64) -> CResult<Vec<u8>> {
    let o = tree.payload(node)?;
    let typ = tree.typ(node);
    let Some(&v) = o.first() else { return Err(e("INVALID_MP4", format!("Truncated {} box", mp4w::type_str(&typ)))) };
    if v != 0 && v != 1 {
        return Err(e("UNSUPPORTED_CONTAINER", format!("Unsupported {} version", mp4w::type_str(&typ))));
    }
    let wide = v == 1 || duration > UINT32_MAX;
    let tw = if v == 1 { 8 } else { 4 };
    let ntw = if wide { 8 } else { 4 };
    let hf = if &typ == b"tkhd" { 8 } else { 4 };
    let old_dur = 4 + tw * 2 + hf;
    let old_rest = old_dur + tw;
    if o.len() < old_rest {
        return Err(e("INVALID_MP4", format!("Truncated {} box", mp4w::type_str(&typ))));
    }
    let read_time = |at: usize| if v == 1 { mp4w::be64(o, at) } else { be32(o, at) as u64 };
    let rest = &o[old_rest..];
    let mut out = Vec::with_capacity(4 + ntw * 3 + hf + rest.len());
    out.push(if wide { 1 } else { 0 });
    out.extend_from_slice(&o[1..4]);
    for at in [4, 4 + tw] {
        let t = read_time(at);
        if wide {
            out.extend_from_slice(&t.to_be_bytes());
        } else {
            out.extend_from_slice(&(t as u32).to_be_bytes());
        }
    }
    let fields_at = out.len();
    out.extend_from_slice(&o[4 + tw * 2..4 + tw * 2 + hf]);
    if let Some(ts) = timescale {
        out[fields_at..fields_at + 4].copy_from_slice(&ts.to_be_bytes());
    }
    if wide {
        out.extend_from_slice(&duration.to_be_bytes());
    } else {
        out.extend_from_slice(&(duration as u32).to_be_bytes());
    }
    out.extend_from_slice(rest);
    Ok(out)
}

pub(super) fn movie_timescale(tree: &Tree, mvhd: usize) -> CResult<u32> {
    let p = tree.payload(mvhd)?;
    let Some(&version) = p.first() else { return Err(e("INVALID_MP4", "Truncated mvhd box")) };
    if version > 1 {
        return Err(e("UNSUPPORTED_CONTAINER", "Unsupported mvhd version"));
    }
    let at = if version == 1 { 20 } else { 12 };
    if p.len() < at + 4 {
        return Err(e("INVALID_MP4", "Truncated mvhd box"));
    }
    let v = be32(p, at);
    if v == 0 {
        return Err(e("INVALID_MP4", "Invalid movie timescale"));
    }
    Ok(v)
}

/// replacements: node -> Some(new payload) or None (leave the box out)
fn serialize(tree: &Tree, i: usize, repl: &HashMap<usize, Option<Vec<u8>>>, out: &mut Vec<u8>) -> CResult<()> {
    let n = tree.node(i);
    let _ = serialized_header_size;
    // (a box's own bytes, the media data among them, go straight into `out`)
    if let Some(Some(r)) = repl.get(&i) {
        mp4w::append_box(out, &n.typ, r, n.header)
    } else if !n.children.is_empty() {
        let mut p = Vec::new();
        for &c in &n.children {
            if !matches!(repl.get(&c), Some(None)) {
                serialize(tree, c, repl, &mut p)?;
            }
        }
        mp4w::append_box(out, &n.typ, &p, n.header)
    } else {
        mp4w::append_box(out, &n.typ, tree.payload(i)?, n.header)
    }
}

/// retimeToSource(encodedMp4, timing)
pub fn retime_to_source(encoded: &[u8], timescale: u32, ticks: &[u64]) -> CResult<Vec<u8>> {
    let tree = mp4w::parse(encoded)?;
    if tree.find(ROOT, b"trak").len() != 1 {
        return Err(e("CONTAINER_INVALID", "Encoded file must hold only the video track"));
    }
    let (track, _) = mp4w::select_video_track(&tree)?;
    if !tree.find(track, b"edts").is_empty() {
        return Err(e("CONTAINER_INVALID", "Encoded track has an edit list"));
    }
    let samples = mp4w::build_sample_index(&tree, track)?;
    if samples.len() != ticks.len() {
        return Err(e("FRAME_COUNT_MISMATCH", format!("Encoded {} frames, the original has {}", samples.len(), ticks.len())));
    }
    for i in 1..samples.len() {
        if samples[i].pts <= samples[i - 1].pts {
            return Err(e("CONTAINER_INVALID", "Encoded frames are reordered"));
        }
    }
    let moovs: Vec<usize> = tree.top().iter().copied().filter(|&c| &tree.typ(c) == b"moov").collect();
    let mdats: Vec<usize> = tree.top().iter().copied().filter(|&c| &tree.typ(c) == b"mdat").collect();
    if moovs.len() != 1 || mdats.is_empty() || mdats.iter().any(|&m| tree.node(m).end > tree.node(moovs[0]).start) {
        return Err(e("CONTAINER_INVALID", "Encoded moov must follow its media data"));
    }
    let stbl = mp4w::sample_table(&tree, track)?;
    let stts = tree.children_of(stbl, b"stts").first().copied();
    let ctts = tree.children_of(stbl, b"ctts");
    let mdhd = tree.find(track, b"mdhd").first().copied();
    let tkhd = tree.find(track, b"tkhd").first().copied();
    let mvhd = tree.find(ROOT, b"mvhd").first().copied();
    let (Some(stts), Some(mdhd), Some(tkhd), Some(mvhd)) = (stts, mdhd, tkhd, mvhd) else {
        return Err(e("CONTAINER_INVALID", "Encoded track is missing timing boxes"));
    };
    let total: u128 = ticks.iter().map(|&t| t as u128).sum();
    let mts = movie_timescale(&tree, mvhd)? as u128;
    let movie = ((total * mts + timescale as u128 / 2) / timescale as u128) as u64;
    let mut repl: HashMap<usize, Option<Vec<u8>>> = HashMap::new();
    repl.insert(stts, Some(stts_payload(ticks)));
    repl.insert(mdhd, Some(timed_header_payload(&tree, mdhd, Some(timescale), total as u64)?));
    repl.insert(tkhd, Some(timed_header_payload(&tree, tkhd, None, movie)?));
    repl.insert(mvhd, Some(timed_header_payload(&tree, mvhd, None, movie)?));
    for c in ctts {
        repl.insert(c, None);
    }
    let mut out = Vec::with_capacity(encoded.len() + 64);
    for &c in tree.top() {
        serialize(&tree, c, &repl, &mut out)?;
    }
    // Prove it: the same samples at the same bytes, the original timing.
    let t2 = mp4w::parse(&out)?;
    let (tr2, _) = mp4w::select_video_track(&t2)?;
    let check = mp4w::build_sample_index(&t2, tr2)?;
    let mut pts: i128 = 0;
    let same = check.len() == samples.len()
        && check.iter().enumerate().all(|(i, s)| {
            let expected = ticks[i] as i128;
            let ok = s.offset == samples[i].offset && s.size == samples[i].size && s.dts == pts && s.pts == pts && s.duration as i128 == expected;
            pts += expected;
            ok
        });
    if !same {
        return Err(e("CONTAINER_INVALID", "Retimed track does not match the original timing"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::converter::mp4w::tests::{bx, simple};

    #[test]
    fn frames_left_out_are_counted_as_the_decoder_shows_them() {
        let u = |samples: Vec<usize>, zero: Vec<usize>| Undecodable { frames: Some(samples.len()), samples, reason: None, timescale: Some(1000), duration_ticks: Some(vec![]), zero_length: zero };
        let lead = |frames: usize| LeadIn { frames: Some(frames), hold: frames, sync_sample_index: Some(frames), reason: None, timescale: None, duration_ticks: None };
        // from the first frame
        assert_eq!(filtered_frames(Some(&lead(0)), Some(&u(vec![10], vec![10]))), vec![10]);
        // after 5 frames before the first keyframe (never decoded)
        assert_eq!(filtered_frames(Some(&lead(5)), Some(&u(vec![5, 20], vec![5, 20]))), vec![0, 15]);
        // after a frame the decoder skips, and one it skips is never filtered too
        assert_eq!(filtered_frames(Some(&lead(0)), Some(&u(vec![16, 17, 30], vec![17, 30]))), vec![16, 29]);
        assert_eq!(filtered_frames(Some(&lead(0)), Some(&u(vec![16], vec![]))), Vec::<usize>::new());
        // nothing dropped, or not known: nothing filtered
        assert!(filtered_frames(Some(&lead(0)), Some(&Undecodable { frames: None, ..u(vec![10], vec![10]) })).is_empty());
        // (inconsistent: a zero-length frame before the first keyframe) nothing filtered,
        // so the encode's frame count does not match and the clip is refused
        assert!(filtered_frames(Some(&lead(5)), Some(&u(vec![2], vec![2]))).is_empty());
        // a lead-in's timing with a frame that lasts no time is never given to the encode
        let held = LeadIn { timescale: Some(1000), duration_ticks: Some(vec![33, 33, 0, 33]), ..lead(1) };
        assert_eq!(source_timing_for(Some(&held), None), None);
        assert_eq!(source_timing_for(Some(&LeadIn { duration_ticks: Some(vec![33, 33, 34, 33]), ..held }), None), Some((1000, vec![33, 33, 34, 33])));
    }

    #[test]
    fn header_only_timing_boxes_are_refused_not_a_crash() {
        for typ in [b"mdhd", b"tkhd", b"mvhd"] {
            let f = bx(typ, b"");
            let t = mp4w::parse(&f).unwrap();
            let node = t.top()[0];
            assert_eq!(timed_header_payload(&t, node, None, 10).err().unwrap().code, "INVALID_MP4");
        }
        let f = bx(b"mvhd", b"");
        let t = mp4w::parse(&f).unwrap();
        assert_eq!(movie_timescale(&t, t.top()[0]).err().unwrap().code, "INVALID_MP4");
        // a whole encode whose mvhd is only a header
        let one = simple(&[b"abcd"], b"vide");
        let t = mp4w::parse(&one).unwrap();
        let moov = t.top().iter().copied().find(|&c| &t.typ(c) == b"moov").unwrap();
        let start = t.node(moov).start as usize;
        let trak = t.payload(moov).unwrap().to_vec();
        let f = [one[..start].to_vec(), bx(b"moov", &[bx(b"mvhd", b""), trak].concat())].concat();
        assert_eq!(retime_to_source(&f, 1000, &[33]).err().unwrap().code, "INVALID_MP4");
    }
}
