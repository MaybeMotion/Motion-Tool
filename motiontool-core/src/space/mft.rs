//! The fast scan: read an NTFS drive's Master File Table directly (admin only).
//!
//! The MFT holds one 1 KB record per file and folder, with its name(s), parent
//! folder, size and times, so one sequential read of it gives the whole tree in
//! seconds, with no folder opened. This is how WizTree and Everything do it.
//!
//! Read-only: the volume is opened for reading and nothing is ever written.
//! If anything looks wrong the caller falls back to the folder walk.
//!
//! Layout notes (all little-endian):
//! * boot sector: bytes/sector @0x0B (u16), sectors/cluster @0x0D (u8),
//!   $MFT cluster @0x30 (u64), clusters per record @0x40 (i8; negative = 2^-n bytes)
//! * record: "FILE", fixup array offset @0x04 / count @0x06, first attribute
//!   @0x14, flags @0x16 (1 in use, 2 folder), base record @0x20
//! * attribute: type @0, length @4, non-resident @8, name length @9, flags @0x0C;
//!   resident value length @0x10 / offset @0x14; non-resident first VCN @0x10,
//!   run list offset @0x20, compression unit @0x22, allocated @0x28, size @0x30,
//!   compressed/sparse allocated @0x40

use std::fs::File;
use std::os::windows::fs::FileExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use rayon::prelude::*;

use super::tree::{self, Builder, Id, Method, Tree, ROOT};
use super::walk::is_link_tag;
use super::Progress;
use crate::{Error, Result};

const ROOT_RECORD: u64 = 5;
const BADCLUS_RECORD: u64 = 8;
/// Records below this are NTFS's own files ($MFT, $LogFile, $Bitmap…).
const FIRST_USER_RECORD: u64 = 24;

const AT_STANDARD_INFORMATION: u32 = 0x10;
const AT_ATTRIBUTE_LIST: u32 = 0x20;
const AT_FILE_NAME: u32 = 0x30;
const AT_DATA: u32 = 0x80;
const AT_REPARSE_POINT: u32 = 0xC0;
const AT_END: u32 = 0xFFFF_FFFF;

const NS_DOS: u8 = 2;

fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?))
}
fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}
fn u64_at(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geometry {
    pub bytes_per_sector: u64,
    pub cluster: u64,
    pub mft_lcn: u64,
    pub record_size: u64,
}

/// Reads the NTFS boot sector. None if it isn't NTFS.
pub fn geometry(boot: &[u8]) -> Option<Geometry> {
    if boot.get(3..11)? != b"NTFS    " {
        return None;
    }
    let bps = u16_at(boot, 0x0B)? as u64;
    let spc = *boot.get(0x0D)? as u64;
    // Sectors per cluster above 128 are stored as a negative power of two.
    let spc = if spc > 128 { 1u64 << (256 - spc) } else { spc };
    let cluster = bps * spc;
    let mft_lcn = u64_at(boot, 0x30)?;
    let cpr = *boot.get(0x40)? as i8;
    let record_size = if cpr < 0 {
        1u64 << (-cpr as u32)
    } else {
        cpr as u64 * cluster
    };
    if !(256..=4096).contains(&bps) || cluster == 0 || !(256..=65536).contains(&record_size) {
        return None;
    }
    Some(Geometry {
        bytes_per_sector: bps,
        cluster,
        mft_lcn,
        record_size,
    })
}

/// Undoes the "update sequence" protection. False if the record is torn.
pub fn fixup(rec: &mut [u8], sector: usize) -> bool {
    let (Some(off), Some(count)) = (u16_at(rec, 4), u16_at(rec, 6)) else {
        return false;
    };
    let (off, count) = (off as usize, count as usize);
    if count == 0 || off + count * 2 > rec.len() || (count - 1) * sector > rec.len() {
        return false;
    }
    let usn = [rec[off], rec[off + 1]];
    for i in 1..count {
        let end = i * sector - 2;
        if rec[end..end + 2] != usn {
            return false;
        }
        rec[end] = rec[off + i * 2];
        rec[end + 1] = rec[off + i * 2 + 1];
    }
    true
}

/// A data run: `len` clusters starting at cluster `lcn` (None = sparse).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Run {
    pub lcn: Option<u64>,
    pub len: u64,
}

pub fn runs(mut b: &[u8]) -> Vec<Run> {
    let mut out = Vec::new();
    let mut lcn: i64 = 0;
    while let Some(&h) = b.first() {
        if h == 0 {
            break;
        }
        let (ls, os) = ((h & 0x0F) as usize, (h >> 4) as usize);
        if ls == 0 || ls > 8 || os > 8 || b.len() < 1 + ls + os {
            break;
        }
        let mut len = 0u64;
        for i in 0..ls {
            len |= (b[1 + i] as u64) << (8 * i);
        }
        if os == 0 {
            out.push(Run { lcn: None, len });
        } else {
            let mut off = 0i64;
            for i in 0..os {
                off |= (b[1 + ls + i] as i64) << (8 * i);
            }
            // Sign-extend.
            let shift = 64 - 8 * os as u32;
            off = (off << shift) >> shift;
            lcn += off;
            out.push(Run {
                lcn: Some(lcn as u64),
                len,
            });
        }
        b = &b[1 + ls + os..];
    }
    out
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Parsed {
    pub index: u64,
    /// Non-zero for an extension record: the record it belongs to.
    pub base: u64,
    pub dir: bool,
    /// (parent record, name, namespace)
    pub names: Vec<(u64, String, u8)>,
    pub size: u64,
    pub alloc: u64,
    /// FILETIME
    pub modified: u64,
    pub attrs: u32,
    pub has_si: bool,
    pub reparse_tag: u32,
    pub attribute_list: bool,
    /// The $DATA run list (only kept for $MFT itself).
    pub runs: Vec<Run>,
}

/// Parses one record (after `fixup`). None if it's unused or not a file record.
pub fn parse(rec: &[u8], index: u64, keep_runs: bool) -> Option<Parsed> {
    if rec.get(0..4)? != b"FILE" {
        return None;
    }
    let flags = u16_at(rec, 0x16)?;
    if flags & 1 == 0 {
        return None;
    }
    let mut p = Parsed {
        index,
        base: u64_at(rec, 0x20)? & 0xFFFF_FFFF_FFFF,
        dir: flags & 2 != 0,
        ..Default::default()
    };
    let mut o = u16_at(rec, 0x14)? as usize;
    let used = (u32_at(rec, 0x18)? as usize).min(rec.len());
    while o + 16 <= used {
        let ty = u32_at(rec, o)?;
        if ty == AT_END {
            break;
        }
        let len = u32_at(rec, o + 4)? as usize;
        if len < 16 || o + len > used {
            break;
        }
        let a = &rec[o..o + len];
        let non_resident = a[8] != 0;
        let named = a[9] != 0;
        let value = |a: &[u8]| -> Option<(usize, usize)> {
            let vl = u32_at(a, 0x10)? as usize;
            let vo = u16_at(a, 0x14)? as usize;
            (vo + vl <= a.len()).then_some((vo, vl))
        };
        match ty {
            AT_STANDARD_INFORMATION if !non_resident => {
                if let Some((vo, vl)) = value(a) {
                    if vl >= 0x24 {
                        p.modified = u64_at(a, vo + 0x08)?;
                        p.attrs = u32_at(a, vo + 0x20)?;
                        p.has_si = true;
                    }
                }
            }
            AT_ATTRIBUTE_LIST => p.attribute_list = true,
            AT_FILE_NAME if !non_resident => {
                if let Some((vo, vl)) = value(a) {
                    let v = &a[vo..vo + vl];
                    if v.len() >= 0x42 {
                        let parent = u64_at(v, 0)? & 0xFFFF_FFFF_FFFF;
                        let n = v[0x40] as usize;
                        let ns = v[0x41];
                        if v.len() >= 0x42 + n * 2 {
                            let units: Vec<u16> = (0..n)
                                .map(|i| u16::from_le_bytes([v[0x42 + i * 2], v[0x43 + i * 2]]))
                                .collect();
                            p.names.push((parent, String::from_utf16_lossy(&units), ns));
                        }
                    }
                }
            }
            AT_DATA => {
                // $BadClus:$Bad is as big as the drive but holds nothing.
                if named && (index == BADCLUS_RECORD || p.base == BADCLUS_RECORD) {
                    o += len;
                    continue;
                }
                if non_resident {
                    if u64_at(a, 0x10)? == 0 {
                        let attr_flags = u16_at(a, 0x0C)?;
                        let alloc = if attr_flags & 0x8001 != 0 && len >= 0x48 {
                            u64_at(a, 0x40)?
                        } else {
                            u64_at(a, 0x28)?
                        };
                        p.size += u64_at(a, 0x30)?;
                        p.alloc += alloc;
                    }
                    if keep_runs && !named {
                        let ro = u16_at(a, 0x20)? as usize;
                        if ro < a.len() {
                            p.runs.extend(runs(&a[ro..]));
                        }
                    }
                } else if let Some((_, vl)) = value(a) {
                    p.size += vl as u64; // stored inside the record: no clusters
                }
            }
            AT_REPARSE_POINT => {
                if non_resident {
                    p.reparse_tag = 0x8000_0000; // unknown but not a link
                } else if let Some((vo, vl)) = value(a) {
                    if vl >= 4 {
                        p.reparse_tag = u32_at(a, vo)?;
                    }
                }
            }
            _ => {}
        }
        o += len;
    }
    Some(p)
}

/// Opens `\\.\C:` for reading (needs admin).
fn open_volume(letter: char) -> Result<File> {
    std::fs::OpenOptions::new()
        .read(true)
        .open(format!(r"\\.\{letter}:"))
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::PermissionDenied {
                Error::NeedsAdmin
            } else {
                Error::Io(e)
            }
        })
}

/// Scans a whole NTFS drive, e.g. `C:\`.
pub fn scan(root: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(&Progress)) -> Result<Tree> {
    let started = Instant::now();
    let s = root.to_string_lossy();
    let letter = s
        .chars()
        .next()
        .filter(|c| c.is_ascii_alphabetic() && s.get(1..2) == Some(":"))
        .ok_or_else(|| Error::Other("the fast scan needs a drive letter".into()))?;
    let vol = open_volume(letter)?;
    let mut boot = vec![0u8; 512];
    vol.seek_read(&mut boot, 0)?;
    let g = geometry(&boot).ok_or_else(|| Error::Other("not an NTFS drive".into()))?;
    let rs = g.record_size as usize;
    let sector = g.bytes_per_sector as usize;

    // Record 0 is $MFT itself: its run list says where the rest is.
    let mut first = vec![0u8; rs.max(sector)];
    vol.seek_read(&mut first, g.mft_lcn * g.cluster)?;
    let first = &mut first[..rs];
    if !fixup(first, sector) {
        return Err(Error::Other("the MFT's first record is damaged".into()));
    }
    let me = parse(first, 0, true)
        .ok_or_else(|| Error::Other("the MFT's first record isn't readable".into()))?;
    if me.attribute_list {
        return Err(Error::Other(
            "the MFT is very fragmented (attribute list); using the folder walk instead".into(),
        ));
    }
    let total_records = me.size / g.record_size;
    if me.runs.is_empty() || total_records == 0 {
        return Err(Error::Other("the MFT has no data runs".into()));
    }

    // Read it run by run in big chunks, parsing each chunk in parallel.
    let mut parsed: Vec<Parsed> = Vec::with_capacity(total_records as usize);
    let mut index = 0u64;
    let chunk_bytes = (8 << 20) / g.cluster * g.cluster;
    let mut buf = vec![0u8; chunk_bytes as usize];
    let mut last = Instant::now();
    'runs: for run in &me.runs {
        let Some(lcn) = run.lcn else {
            index += run.len * g.cluster / g.record_size;
            continue;
        };
        let mut done = 0u64;
        let bytes = run.len * g.cluster;
        while done < bytes {
            if cancel.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
            if index >= total_records {
                break 'runs;
            }
            let want = (bytes - done)
                .min(chunk_bytes)
                .min((total_records - index) * g.record_size);
            let want = want.div_ceil(g.cluster) * g.cluster;
            let b = &mut buf[..want as usize];
            vol.seek_read(b, lcn * g.cluster + done)?;
            let base = index;
            let got: Vec<Parsed> = b
                .par_chunks_mut(rs)
                .enumerate()
                .filter_map(|(i, rec)| {
                    let idx = base + i as u64;
                    if idx >= total_records || !fixup(rec, sector) {
                        return None;
                    }
                    parse(rec, idx, false)
                })
                .collect();
            parsed.extend(got);
            index += want / g.record_size;
            done += want;
            if last.elapsed().as_millis() >= 100 {
                last = Instant::now();
                progress(&Progress {
                    phase: "Reading the MFT",
                    files: parsed.len() as u64,
                    current: format!("{letter}:"),
                    fraction: Some((index as f32 / total_records as f32).min(1.0)),
                });
            }
        }
    }
    progress(&Progress {
        phase: "Building the tree",
        files: parsed.len() as u64,
        current: format!("{letter}:"),
        fraction: Some(1.0),
    });
    Ok(build(root, parsed, total_records, started))
}

/// Turns parsed records into a tree (separate for tests).
pub fn build(root: &Path, parsed: Vec<Parsed>, total_records: u64, started: Instant) -> Tree {
    let n = total_records as usize;
    // Fold extension records into their base record.
    let mut recs: Vec<Option<Parsed>> = vec![None; n];
    let mut ext: Vec<Parsed> = Vec::new();
    for p in parsed {
        let i = p.index as usize;
        if p.base != 0 {
            ext.push(p);
        } else if i < n {
            recs[i] = Some(p);
        }
    }
    for e in ext {
        if let Some(Some(b)) = recs.get_mut(e.base as usize) {
            b.size += e.size;
            b.alloc += e.alloc;
            b.names.extend(e.names);
            if e.reparse_tag != 0 {
                b.reparse_tag = e.reparse_tag;
            }
        }
    }

    let mut b = Builder::new(root, Method::Mft);
    // Record → node id for folders (children point at their parent's record).
    let mut node_of: Vec<Id> = vec![u32::MAX; n];
    node_of[ROOT_RECORD as usize] = ROOT;
    let mut pending: Vec<(Id, u64)> = Vec::new();
    for r in recs.iter().flatten() {
        if r.index == ROOT_RECORD || r.names.is_empty() {
            continue;
        }
        // One name per link: drop DOS 8.3 names when a long name exists for the same folder.
        let mut names: Vec<&(u64, String, u8)> =
            r.names.iter().filter(|(_, _, ns)| *ns != NS_DOS).collect();
        if names.is_empty() {
            names = r.names.iter().collect();
        }
        names.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
        let mut flags = if r.dir { tree::DIR } else { 0 };
        if r.attrs & 0x6 == 0x6 || r.index < FIRST_USER_RECORD {
            flags |= tree::SYSTEM;
        }
        if r.attrs & (0x1000 | 0x40000 | 0x400000) != 0 {
            flags |= tree::CLOUD;
        }
        if r.reparse_tag != 0 && is_link_tag(r.reparse_tag) {
            flags |= tree::LINK;
        }
        let modified = tree::filetime_to_unix(r.modified);
        for (k, (parent, name, _)) in names.iter().enumerate() {
            let extra = if k > 0 { tree::HARDLINK } else { 0 };
            let (size, alloc) = if k > 0 || r.dir {
                (0, 0)
            } else {
                (r.size, r.alloc)
            };
            let id = b.add(u32::MAX, name, flags | extra, size, alloc, modified);
            if k == 0 && r.dir {
                node_of[r.index as usize] = id;
            }
            pending.push((id, *parent));
        }
    }
    for (id, parent) in pending {
        let p = node_of.get(parent as usize).copied().unwrap_or(u32::MAX);
        b.set_parent(id, p);
    }
    b.finish(started.elapsed().as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 1 KB record with fixups applied the way NTFS writes them.
    fn record(index: u64, dir: bool, base: u64, attrs: &[Vec<u8>]) -> Vec<u8> {
        let mut r = vec![0u8; 1024];
        r[0..4].copy_from_slice(b"FILE");
        r[4..6].copy_from_slice(&0x30u16.to_le_bytes()); // fixup array at 0x30
        r[6..8].copy_from_slice(&3u16.to_le_bytes()); // usn + 2 sectors
        r[0x14..0x16].copy_from_slice(&0x38u16.to_le_bytes());
        r[0x16..0x18].copy_from_slice(&(1u16 | if dir { 2 } else { 0 }).to_le_bytes());
        r[0x20..0x28].copy_from_slice(&base.to_le_bytes());
        r[0x2C..0x30].copy_from_slice(&(index as u32).to_le_bytes());
        let mut o = 0x38;
        for a in attrs {
            r[o..o + a.len()].copy_from_slice(a);
            o += a.len();
        }
        r[o..o + 4].copy_from_slice(&AT_END.to_le_bytes());
        r[0x18..0x1C].copy_from_slice(&((o + 8) as u32).to_le_bytes());
        // Protect: save each sector's last two bytes into the array, write the usn there.
        let usn = [0x07, 0x00];
        r[0x30..0x32].copy_from_slice(&usn);
        for i in 1..3 {
            let end = i * 512 - 2;
            r[0x30 + i * 2] = r[end];
            r[0x31 + i * 2] = r[end + 1];
            r[end..end + 2].copy_from_slice(&usn);
        }
        r
    }

    fn resident(ty: u32, value: &[u8]) -> Vec<u8> {
        let len = (0x18 + value.len()).div_ceil(8) * 8;
        let mut a = vec![0u8; len];
        a[0..4].copy_from_slice(&ty.to_le_bytes());
        a[4..8].copy_from_slice(&(len as u32).to_le_bytes());
        a[0x10..0x14].copy_from_slice(&(value.len() as u32).to_le_bytes());
        a[0x14..0x16].copy_from_slice(&0x18u16.to_le_bytes());
        a[0x18..0x18 + value.len()].copy_from_slice(value);
        a
    }

    fn file_name(parent: u64, name: &str, ns: u8) -> Vec<u8> {
        let units: Vec<u16> = name.encode_utf16().collect();
        let mut v = vec![0u8; 0x42 + units.len() * 2];
        v[0..8].copy_from_slice(&(parent | (1 << 48)).to_le_bytes()); // sequence number in the top bits
        v[0x40] = units.len() as u8;
        v[0x41] = ns;
        for (i, u) in units.iter().enumerate() {
            v[0x42 + i * 2..0x44 + i * 2].copy_from_slice(&u.to_le_bytes());
        }
        resident(AT_FILE_NAME, &v)
    }

    fn std_info(modified: u64, attrs: u32) -> Vec<u8> {
        let mut v = vec![0u8; 0x48];
        v[0x08..0x10].copy_from_slice(&modified.to_le_bytes());
        v[0x20..0x24].copy_from_slice(&attrs.to_le_bytes());
        resident(AT_STANDARD_INFORMATION, &v)
    }

    fn non_resident_data(size: u64, alloc: u64, runlist: &[u8]) -> Vec<u8> {
        let len = (0x40 + runlist.len()).div_ceil(8) * 8;
        let mut a = vec![0u8; len];
        a[0..4].copy_from_slice(&AT_DATA.to_le_bytes());
        a[4..8].copy_from_slice(&(len as u32).to_le_bytes());
        a[8] = 1;
        a[0x20..0x22].copy_from_slice(&0x40u16.to_le_bytes());
        a[0x28..0x30].copy_from_slice(&alloc.to_le_bytes());
        a[0x30..0x38].copy_from_slice(&size.to_le_bytes());
        a[0x40..0x40 + runlist.len()].copy_from_slice(runlist);
        a
    }

    fn parse_raw(mut r: Vec<u8>, index: u64) -> Parsed {
        assert!(fixup(&mut r, 512));
        parse(&r, index, true).unwrap()
    }

    #[test]
    fn boot_sector() {
        let mut b = vec![0u8; 512];
        b[3..11].copy_from_slice(b"NTFS    ");
        b[0x0B..0x0D].copy_from_slice(&512u16.to_le_bytes());
        b[0x0D] = 8;
        b[0x30..0x38].copy_from_slice(&786432u64.to_le_bytes());
        b[0x40] = 0xF6; // -10 → 1024-byte records
        assert_eq!(
            geometry(&b),
            Some(Geometry {
                bytes_per_sector: 512,
                cluster: 4096,
                mft_lcn: 786432,
                record_size: 1024
            })
        );
        b[3] = b'F';
        assert_eq!(geometry(&b), None);
    }

    #[test]
    fn run_lists() {
        // 0x21: 1-byte length, 2-byte offset. 0x01: no offset = a sparse run.
        let r = runs(&[0x21, 0x10, 0x00, 0x01, 0x01, 0x08, 0x00]);
        assert_eq!(
            r,
            vec![
                Run {
                    lcn: Some(0x100),
                    len: 0x10
                },
                Run { lcn: None, len: 8 }
            ]
        );
        let r = runs(&[0x11, 0x04, 0x20, 0x11, 0x02, 0xF0, 0x00]);
        // Second run goes back: offset 0xF0 is -16.
        assert_eq!(
            r,
            vec![
                Run {
                    lcn: Some(0x20),
                    len: 4
                },
                Run {
                    lcn: Some(0x10),
                    len: 2
                }
            ]
        );
    }

    #[test]
    fn torn_record_is_refused() {
        let mut r = record(30, false, 0, &[]);
        r[1022] = 0x99;
        assert!(!fixup(&mut r, 512));
    }

    #[test]
    fn parses_names_sizes_and_times() {
        let p = parse_raw(
            record(
                40,
                false,
                0,
                &[
                    std_info(133_000_000_000_000_000, 0x20),
                    file_name(5, "GAME~1.PAK", 2),
                    file_name(5, "game.pak", 1),
                    non_resident_data(10_000, 12_288, &[0x11, 0x03, 0x40, 0x00]),
                ],
            ),
            40,
        );
        assert_eq!(p.names.len(), 2);
        assert_eq!(p.names[1], (5, "game.pak".to_string(), 1));
        assert_eq!((p.size, p.alloc), (10_000, 12_288));
        assert_eq!(p.modified, 133_000_000_000_000_000);
        assert_eq!(
            p.runs,
            vec![Run {
                lcn: Some(0x40),
                len: 3
            }]
        );
        assert!(!p.dir);
        // A small file stored inside its record.
        let small = parse_raw(
            record(
                41,
                false,
                0,
                &[file_name(5, "a.txt", 1), resident(AT_DATA, b"hello")],
            ),
            41,
        );
        assert_eq!((small.size, small.alloc), (5, 0));
    }

    #[test]
    fn unused_records_are_skipped() {
        let mut r = record(50, false, 0, &[file_name(5, "x", 1)]);
        r[0x16] = 0;
        assert!(fixup(&mut r, 512));
        assert!(parse(&r, 50, false).is_none());
    }

    #[test]
    fn builds_a_tree_with_hard_links_and_extensions() {
        let recs = vec![
            parse_raw(record(5, true, 0, &[file_name(5, ".", 1)]), 5),
            parse_raw(record(30, true, 0, &[file_name(5, "Games", 1)]), 30),
            parse_raw(
                record(
                    31,
                    false,
                    0,
                    &[
                        file_name(30, "big.pak", 1),
                        file_name(5, "big-link.pak", 1),
                        non_resident_data(1000, 4096, &[0x11, 0x01, 0x10, 0x00]),
                    ],
                ),
                31,
            ),
            // An extension record carrying more of file 32's data.
            parse_raw(record(32, false, 0, &[file_name(30, "frag.bin", 1)]), 32),
            parse_raw(
                record(
                    33,
                    false,
                    32,
                    &[non_resident_data(7000, 8192, &[0x11, 0x02, 0x20, 0x00])],
                ),
                33,
            ),
            // Parent folder never existed: dropped.
            parse_raw(
                record(
                    34,
                    false,
                    0,
                    &[file_name(99, "lost.bin", 1), resident(AT_DATA, b"x")],
                ),
                34,
            ),
        ];
        let t = build(Path::new(r"C:\"), recs, 100, Instant::now());
        assert_eq!(t.method, Method::Mft);
        let games = t.find(Path::new(r"C:\Games")).unwrap();
        assert_eq!(t.node(games).size, 8000);
        assert_eq!(t.node(ROOT).size, 8000, "the hard link isn't counted twice");
        let link = t.find(Path::new(r"C:\big-link.pak")).unwrap();
        assert!(t.node(link).has(tree::HARDLINK));
        assert_eq!(t.node(ROOT).files, 2);
        assert!(t.find(Path::new(r"C:\lost.bin")).is_none());
    }

    /// Needs admin: `cargo test -p motiontool-core real_mft -- --ignored`.
    #[test]
    #[ignore]
    fn real_mft() {
        let cancel = AtomicBool::new(false);
        let t = scan(Path::new(r"C:\"), &cancel, &mut |_| {}).unwrap();
        let walked =
            super::super::walk::scan(Path::new(r"C:\Program Files"), &cancel, &mut |_| {}).unwrap();
        let pf = t.find(Path::new(r"C:\Program Files")).unwrap();
        let (a, b) = (t.node(pf).size as f64, walked.node(ROOT).size as f64);
        println!(
            "{} nodes in {} ms; Program Files MFT {a} vs walk {b}",
            t.len(),
            t.scan_ms
        );
        assert!((a - b).abs() / b < 0.05);
    }
}
