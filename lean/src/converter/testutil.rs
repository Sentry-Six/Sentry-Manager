//! Small helpers for the converter's tests.

use super::owned;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// A scratch folder removed when dropped.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn tempdir() -> std::io::Result<TempDir> {
    static N: AtomicUsize = AtomicUsize::new(0);
    let d = std::env::temp_dir().join(format!("lean-conv-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d)?;
    Ok(TempDir(std::fs::canonicalize(&d)?))
}

/// A share whose server refuses writes in some folders while its mount allows them.
pub struct RefusingShare {
    root: PathBuf,
    refused: Arc<Mutex<BTreeSet<PathBuf>>>,
    tried: Arc<Mutex<Vec<PathBuf>>>,
    _share: super::mount_place::TestShare,
    _serial: std::sync::MutexGuard<'static, ()>,
}

impl RefusingShare {
    pub fn new(root: &Path) -> Self {
        let _serial = owned::TEST_HOOK_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let root = root.canonicalize().unwrap();
        let (refused, tried) = (Arc::new(Mutex::new(BTreeSet::new())), Arc::new(Mutex::new(Vec::new())));
        let (no, seen, at) = (refused.clone(), tried.clone(), root.clone());
        *owned::TEST_HOOK.write().unwrap() = Some(Arc::new(move |event: &str, dir: &Path, _: &Path| {
            if event != "write-trial" || !dir.starts_with(&at) { return Ok(()); }
            seen.lock().unwrap().push(dir.to_path_buf());
            if no.lock().unwrap().contains(dir) { Err(std::io::Error::from_raw_os_error(libc::EACCES)) } else { Ok(()) }
        }));
        Self { _share: super::mount_place::TestShare::new(&root), root, refused, tried, _serial }
    }

    pub fn refuse(&self, dirs: &[&Path]) {
        *self.refused.lock().unwrap() = dirs.iter().map(|d| d.to_path_buf()).collect();
    }

    /// The folders a write was tried in since the last call, one entry per trial.
    pub fn tried(&self) -> Vec<PathBuf> { std::mem::take(&mut self.tried.lock().unwrap()) }
}

impl Drop for RefusingShare {
    fn drop(&mut self) {
        *owned::TEST_HOOK.write().unwrap() = None;
        super::folder_access::forget_refused(&self.root);
    }
}

/// A copy of an MP4 (one video track) whose given samples last no time, as
/// in a car's file where two frames got the same time: their stts durations
/// are set to 0 and every other sample keeps its own (so the ones after move
/// earlier). Box sizes, stco/co64 offsets (moov before mdat) and the
/// mdhd/tkhd/mvhd durations are kept consistent; nothing else changes.
pub fn with_zero_length(mp4: &[u8], zero: &[usize]) -> Vec<u8> {
    fn be32(b: &[u8], at: usize) -> u32 {
        u32::from_be_bytes(b[at..at + 4].try_into().unwrap())
    }
    fn be64(b: &[u8], at: usize) -> u64 {
        u64::from_be_bytes(b[at..at + 8].try_into().unwrap())
    }
    /// (start, size) of each box on the path, the last one the box itself
    fn find(b: &[u8], path: &[&[u8; 4]]) -> Option<Vec<(usize, usize)>> {
        let (mut o, mut e) = (0, b.len());
        let mut chain = vec![];
        for (depth, want) in path.iter().enumerate() {
            let mut hit = None;
            while o + 8 <= e {
                let size = be32(b, o) as usize;
                assert!(size >= 8 && o + size <= e, "plain 32-bit box sizes only");
                if &b[o + 4..o + 8] == *want {
                    hit = Some((o, size));
                    break;
                }
                o += size;
            }
            let (bo, bs) = hit?;
            chain.push((bo, bs));
            if depth + 1 < path.len() {
                o = bo + 8;
                e = bo + bs;
            }
        }
        Some(chain)
    }
    let mut b = mp4.to_vec();
    let stbl: [&[u8; 4]; 5] = [b"moov", b"trak", b"mdia", b"minf", b"stbl"];
    let at = |name: &'static [u8; 4]| -> Vec<&'static [u8; 4]> { let mut p: Vec<&[u8; 4]> = stbl.to_vec(); p.push(name); p };
    let chain = find(&b, &at(b"stts")).expect("stts");
    let (so, ss) = *chain.last().unwrap();
    let mut durations: Vec<u32> = vec![];
    for i in 0..be32(&b, so + 12) as usize {
        let (c, d) = (be32(&b, so + 16 + 8 * i), be32(&b, so + 20 + 8 * i));
        durations.extend(std::iter::repeat(d).take(c as usize));
    }
    let before: u64 = durations.iter().map(|&d| d as u64).sum();
    for &k in zero {
        durations[k] = 0;
    }
    let mut entries: Vec<(u32, u32)> = vec![];
    for &d in &durations {
        match entries.last_mut() {
            Some(l) if l.1 == d => l.0 += 1,
            _ => entries.push((1, d)),
        }
    }
    let mut stts = vec![];
    stts.extend_from_slice(&((16 + 8 * entries.len()) as u32).to_be_bytes());
    stts.extend_from_slice(b"stts");
    stts.extend_from_slice(&[0, 0, 0, 0]);
    stts.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    for (c, d) in &entries {
        stts.extend_from_slice(&c.to_be_bytes());
        stts.extend_from_slice(&d.to_be_bytes());
    }
    let delta = stts.len() as i64 - ss as i64;
    let moov = chain[0].0;
    let mdat = find(&b, &[b"mdat"]).expect("mdat")[0].0;
    b.splice(so..so + ss, stts);
    for &(bo, bs) in &chain[..chain.len() - 1] {
        b[bo..bo + 4].copy_from_slice(&((bs as i64 + delta) as u32).to_be_bytes());
    }
    if moov < mdat && delta != 0 {
        if let Some(c) = find(&b, &at(b"stco")) {
            let co = c.last().unwrap().0;
            for i in 0..be32(&b, co + 12) as usize {
                let p = co + 16 + 4 * i;
                let v = (be32(&b, p) as i64 + delta) as u32;
                b[p..p + 4].copy_from_slice(&v.to_be_bytes());
            }
        }
        if let Some(c) = find(&b, &at(b"co64")) {
            let co = c.last().unwrap().0;
            for i in 0..be32(&b, co + 12) as usize {
                let p = co + 16 + 8 * i;
                let v = (be64(&b, p) as i64 + delta) as u64;
                b[p..p + 8].copy_from_slice(&v.to_be_bytes());
            }
        }
    }
    // the durations: mdhd in the track's time, tkhd and mvhd in the movie's
    let total: u64 = durations.iter().map(|&d| d as u64).sum();
    let header = |b: &[u8], path: &[&[u8; 4]]| find(b, path).unwrap().last().unwrap().0;
    let mdhd = header(&b, &[b"moov", b"trak", b"mdia", b"mdhd"]);
    let mvhd = header(&b, &[b"moov", b"mvhd"]);
    let tkhd = header(&b, &[b"moov", b"trak", b"tkhd"]);
    let wide = |b: &[u8], o: usize| b[o + 8] == 1;
    let ts = if wide(&b, mdhd) { be32(&b, mdhd + 28) } else { be32(&b, mdhd + 20) } as u64;
    let mts = if wide(&b, mvhd) { be32(&b, mvhd + 28) } else { be32(&b, mvhd + 20) } as u64;
    let movie = (total * mts + ts / 2) / ts;
    let mut put = |o: usize, v0: usize, v1: usize, v: u64| {
        if b[o + 8] == 1 {
            b[o + v1..o + v1 + 8].copy_from_slice(&v.to_be_bytes());
        } else {
            b[o + v0..o + v0 + 4].copy_from_slice(&(v as u32).to_be_bytes());
        }
    };
    put(mdhd, 24, 32, total);
    put(mvhd, 24, 32, movie);
    put(tkhd, 28, 36, movie);
    // an edit list showing the whole track (one that leaves out a zero-length
    // last frame) is shortened by the time taken out
    if let Some(c) = find(&b, &[b"moov", b"trak", b"edts", b"elst"]) {
        let e = c.last().unwrap().0;
        assert_eq!(be32(&b, e + 12), 1, "one edit");
        let removed = ((before - total) * mts + ts / 2) / ts;
        if b[e + 8] == 1 {
            let v = be64(&b, e + 16) - removed;
            b[e + 16..e + 24].copy_from_slice(&v.to_be_bytes());
        } else {
            let v = be32(&b, e + 16) as u64 - removed;
            b[e + 16..e + 20].copy_from_slice(&(v as u32).to_be_bytes());
        }
    }
    b
}

/// Each video sample's pictures: (sample, its slices as (start, end) in the
/// file, frame_num, IDR), the stream's SPS and the NAL length size.
fn slices(mp4: &[u8]) -> (Vec<(Vec<(usize, usize)>, u64, bool)>, super::frame_num::Sps) {
    use super::mp4w;
    let tree = mp4w::parse(mp4).unwrap();
    let (track, _) = mp4w::select_video_track(&tree).unwrap();
    let (ls, avcc) = super::timeline::read_avc_config(&tree, track).unwrap();
    let (sps, _) = super::frame_num::avc_parameter_sets(avcc).unwrap();
    assert_eq!(sps.len(), 1, "one SPS");
    let sps = super::frame_num::parse_sps(&sps[0]).unwrap();
    let mut out = vec![];
    for s in mp4w::build_sample_index(&tree, track).unwrap() {
        let (mut at, end) = (s.offset as usize, s.offset as usize + s.size as usize);
        let mut vcl = vec![];
        let (mut frame_num, mut idr) = (None, false);
        while at < end {
            let size = mp4[at..at + ls].iter().fold(0usize, |v, &b| v << 8 | b as usize);
            let nal = (at + ls, at + ls + size);
            let t = mp4[nal.0] & 0x1f;
            if t == 1 || t == 5 {
                let (n, _) = frame_num_bits(&mp4[nal.0..nal.1], &sps);
                assert!(frame_num.is_none_or(|f| f == n), "the slices of one picture share a frame_num");
                frame_num = Some(n);
                idr = t == 5;
                vcl.push(nal);
            }
            at = nal.1;
        }
        out.push((vcl, frame_num.unwrap_or(0), idr));
    }
    (out, sps)
}

/// A slice header's frame_num and where its first bit is in the RBSP (after
/// the NAL header byte): first_mb_in_slice, slice_type and
/// pic_parameter_set_id (Exp-Golomb), colour_plane_id, then frame_num.
fn frame_num_bits(nal: &[u8], sps: &super::frame_num::Sps) -> (u64, usize) {
    let rbsp = super::tesla_sei::remove_emulation_prevention_bytes(&nal[1..]).expect("valid emulation prevention");
    let bit = |p: usize| ((rbsp[p >> 3] >> (7 - (p & 7))) & 1) as u64;
    let mut p = 0;
    for _ in 0..3 {
        let mut zeros = 0;
        while bit(p) == 0 {
            zeros += 1;
            p += 1;
        }
        p += 1 + zeros;
    }
    if sps.separate_colour_plane == 1 {
        p += 2;
    }
    let n = (0..sps.log2_max_frame_num as usize).fold(0, |v, k| v << 1 | bit(p + k));
    (n, p)
}

/// A copy of an MP4 (one video track, avcC) whose given samples' pictures
/// carry another frame_num, as in a car's file whose encoder repeated one:
/// the fixed-width frame_num of every slice of the sample is rewritten, with
/// the emulation prevention undone and redone. Every NAL unit keeps its size
/// (it panics otherwise), so nothing else in the file changes.
pub fn with_frame_nums(mp4: &[u8], changes: &[(usize, u64)]) -> Vec<u8> {
    let (pictures, sps) = slices(mp4);
    let width = sps.log2_max_frame_num as usize;
    let mut b = mp4.to_vec();
    for &(k, value) in changes {
        assert!(!pictures[k].0.is_empty(), "sample {k} has a picture");
        for &(s, e) in &pictures[k].0 {
            let (_, at) = frame_num_bits(&b[s..e], &sps);
            let mut rbsp = super::tesla_sei::remove_emulation_prevention_bytes(&b[s + 1..e]).unwrap();
            assert_eq!(super::h265::add_emulation_prevention_bytes(&rbsp), &b[s + 1..e], "canonical emulation prevention");
            for i in 0..width {
                let p = at + i;
                let v = ((value >> (width - 1 - i)) & 1) as u8;
                rbsp[p >> 3] = (rbsp[p >> 3] & !(1 << (7 - (p & 7)))) | (v << (7 - (p & 7)));
            }
            let escaped = super::h265::add_emulation_prevention_bytes(&rbsp);
            assert_eq!(escaped.len(), e - s - 1, "sample {k}: the NAL unit keeps its size");
            b[s + 1..e].copy_from_slice(&escaped);
            assert_eq!(frame_num_bits(&b[s..e], &sps).0, value);
        }
    }
    b
}

/// The given samples' pictures repeat the frame_num of the picture before
/// each (a car's encoder that did not move it on). `shift`: the pictures
/// after one, up to the next IDR, move down with it (no gap after the
/// repeat); without it only that picture changes (a gap of one follows).
pub fn with_repeated_frame_num(mp4: &[u8], repeats: &[usize], shift: bool) -> Vec<u8> {
    let (pictures, sps) = slices(mp4);
    let max = 1u64 << sps.log2_max_frame_num;
    let mut frame_num: Vec<u64> = pictures.iter().map(|p| p.1).collect();
    let mut changes: std::collections::BTreeMap<usize, u64> = Default::default();
    for &k in repeats {
        assert!(k > 0 && !pictures[k].2, "sample {k} follows another picture");
        let delta = (frame_num[k] + max - frame_num[k - 1]) % max;
        frame_num[k] = frame_num[k - 1];
        changes.insert(k, frame_num[k]);
        let mut j = k + 1;
        while shift && j < pictures.len() && !pictures[j].2 {
            frame_num[j] = (frame_num[j] + max - delta) % max;
            changes.insert(j, frame_num[j]);
            j += 1;
        }
    }
    with_frame_nums(mp4, &changes.into_iter().collect::<Vec<_>>())
}

/// Each sample's frame_num (0 for a sample without a picture)
pub fn frame_nums(mp4: &[u8]) -> Vec<u64> {
    slices(mp4).0.into_iter().map(|p| p.1).collect()
}
