//! Write a DVD-Video disc image (UDF 1.02 + ISO 9660 "bridge").
//!
//! The same layout, byte for byte, as the Python `udfkit.dvd` (whose module
//! documentation describes it): the ISO 9660 and UDF volume structures, the
//! UDF partition from sector 257 (file set, directories, file entries), the
//! ISO 9660 path tables and directories, the file data with VIDEO_TS placed
//! where its IFO files say, and a tail of 151 anchor sectors (more with
//! `ecc`, up to a whole number of 16-sector ECC blocks).

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Write};

use crate::date::Date;
use crate::error::{strerror, udf, udf_hint, uncaught_os, Error, Result};
use crate::paths;
use crate::pystr::{nfkd_ascii, repr_list, PyStr};
use crate::udf::*;

// --- sector map (absolute sectors) -------------------------------------------
pub const ISO_PVD_SECTOR: u64 = 16;
pub const ISO_TERMINATOR_SECTOR: u64 = 17;
pub const VRS_SECTOR: u64 = 18; // BEA01, NSR02, TEA01
pub const MAIN_VDS_SECTOR: u32 = 32;
pub const RESERVE_VDS_SECTOR: u32 = 48;
pub const VDS_SECTORS: u32 = 16; // ECMA-167 3/8.4.2: at least 16 sectors
pub const LVIS_SECTOR: u32 = 64; // Logical Volume Integrity Sequence
pub const LVIS_SECTORS: u32 = 2;
pub const ANCHOR_SECTOR: u32 = 256; // ECMA-167 3/8.4.2.1, UDF 2.2.3
pub const PARTITION_START: u64 = 257;
pub const TAIL_SECTORS: u64 = 151; // end anchor + genisoimage's 150-sector pad
pub const ECC_SECTORS: u64 = 16; // a DVD's ECC block: 16 sectors of 2048 bytes

pub const DESCRIPTOR_VERSION: u16 = 2; // NSR02 (UDF 1.02)
pub const UDF_REVISION: u16 = 0x0102;
pub const PARTITION_CONTENTS_ID: &[u8] = b"+NSR02";

pub const GIB: u64 = 1 << 30;
pub const DVD_FILE_LIMIT: u64 = GIB;
pub const ISO_FILE_LIMIT: u64 = 0xFFFF_FFFF;
pub const ISO_MAX_DEPTH: usize = 8; // ISO 9660 6.8.2.1

// ==============================================================================
// UDF volume structures
// ==============================================================================

fn tag(buf: Vec<u8>, tag_id: u16, location: u32) -> Vec<u8> {
    tagged(buf, tag_id, DESCRIPTOR_VERSION, location)
}

/// ECMA-167 3/10.2 Anchor Volume Descriptor Pointer.
pub fn anchor_pointer(location: u32, main_vds: u32, reserve_vds: u32) -> Vec<u8> {
    let mut buf = vec![0u8; 512];
    put_u32(&mut buf, 16, VDS_SECTORS * SECTOR as u32);
    put_u32(&mut buf, 20, main_vds);
    put_u32(&mut buf, 24, VDS_SECTORS * SECTOR as u32);
    put_u32(&mut buf, 28, reserve_vds);
    tag(buf, TAG_ANCHOR_POINTER, location)
}

/// ECMA-167 3/10.1 Primary Volume Descriptor (UDF 2.2.2).
pub fn primary_volume(location: u32, label: &PyStr, volume_set: &PyStr, date: &Date) -> Vec<u8> {
    let mut buf = vec![0u8; 512];
    put(&mut buf, 24, &dstring(label, 32));
    for (i, v) in [1u16, 1, 2, 2].iter().enumerate() {
        put_u16(&mut buf, 56 + 2 * i, *v);
    }
    put_u32(&mut buf, 64, 1);
    put_u32(&mut buf, 68, 1);
    put(&mut buf, 72, &dstring(volume_set, 128));
    put(&mut buf, 200, &charspec());
    put(&mut buf, 264, &charspec());
    put(&mut buf, 376, &udf_timestamp(date));
    put(&mut buf, 388, &impl_id());
    tag(buf, TAG_PRIMARY_VOLUME, location)
}

/// ECMA-167 3/10.4 + UDF 2.2.7: "*UDF LV Info" Implementation Use VD.
pub fn implementation_use_volume(location: u32, label: &PyStr) -> Vec<u8> {
    let mut buf = vec![0u8; 512];
    put_u32(&mut buf, 16, 1);
    put(&mut buf, 20, &entity_id(LV_INFO_ID, &UDF_REVISION.to_le_bytes(), 0));
    put(&mut buf, 52, &charspec());
    put(&mut buf, 116, &dstring(label, 128));
    put(&mut buf, 352, &impl_id());
    tag(buf, TAG_IMPLEMENTATION_USE, location)
}

/// ECMA-167 3/10.5 Partition Descriptor (UDF 2.2.14): partition 0, read-only.
pub fn partition(location: u32, start: u32, length: u32) -> Vec<u8> {
    let mut buf = vec![0u8; 512];
    put_u32(&mut buf, 16, 2);
    put_u16(&mut buf, 20, PARTITION_FLAG_ALLOCATED);
    put_u16(&mut buf, 22, 0);
    put(&mut buf, 24, &entity_id(PARTITION_CONTENTS_ID, b"", 0));
    put_u32(&mut buf, 184, ACCESS_READ_ONLY);
    put_u32(&mut buf, 188, start);
    put_u32(&mut buf, 192, length);
    put(&mut buf, 196, &impl_id());
    tag(buf, TAG_PARTITION, location)
}

/// ECMA-167 3/10.6 Logical Volume Descriptor (UDF 2.2.4) with one type 1
/// partition map; the File Set Descriptor is at partition block 0.
pub fn logical_volume(location: u32, label: &PyStr, integrity_sector: u32) -> Vec<u8> {
    let mut buf = vec![0u8; 446];
    put_u32(&mut buf, 16, 3);
    put(&mut buf, 20, &charspec());
    put(&mut buf, 84, &dstring(label, 128));
    put_u32(&mut buf, 212, SECTOR as u32);
    put(&mut buf, 216, &domain_id(UDF_REVISION));
    put_u32(&mut buf, 248, 2 * SECTOR as u32);
    put_u32(&mut buf, 264, 6);
    put_u32(&mut buf, 268, 1);
    put(&mut buf, 272, &impl_id());
    put_u32(&mut buf, 432, LVIS_SECTORS * SECTOR as u32);
    put_u32(&mut buf, 436, integrity_sector);
    put(&mut buf, 440, &[1, 6]);
    put_u16(&mut buf, 442, 1);
    put_u16(&mut buf, 444, 0);
    tag(buf, TAG_LOGICAL_VOLUME, location)
}

/// ECMA-167 3/10.8 Unallocated Space Descriptor: no free extents.
pub fn unallocated_space(location: u32) -> Vec<u8> {
    let mut buf = vec![0u8; 24];
    put_u32(&mut buf, 16, 4);
    tag(buf, TAG_UNALLOCATED_SPACE, location)
}

/// ECMA-167 3/10.9 Terminating Descriptor.
pub fn terminating(location: u32) -> Vec<u8> {
    tag(vec![0u8; 512], TAG_TERMINATING, location)
}

/// ECMA-167 3/10.10 Logical Volume Integrity Descriptor (UDF 2.2.6), closed.
pub fn logical_volume_integrity(location: u32, date: &Date, next_unique_id: u64,
                                partition_length: u32, files: u32, directories: u32) -> Vec<u8> {
    let mut buf = vec![0u8; 88 + 46];
    put(&mut buf, 16, &udf_timestamp(date));
    put_u32(&mut buf, 28, INTEGRITY_CLOSE);
    put_u64(&mut buf, 40, next_unique_id);
    put_u32(&mut buf, 72, 1);
    put_u32(&mut buf, 76, 46);
    put_u32(&mut buf, 80, 0);
    put_u32(&mut buf, 84, partition_length);
    put(&mut buf, 88, &impl_id());
    put_u32(&mut buf, 120, files);
    put_u32(&mut buf, 124, directories);
    for i in 0..3 {
        put_u16(&mut buf, 128 + 2 * i, UDF_REVISION);
    }
    tag(buf, TAG_LOGICAL_VOLUME_INTEGRITY, location)
}

// ==============================================================================
// UDF file structures (locations are partition block numbers)
// ==============================================================================

/// ECMA-167 4/14.1 File Set Descriptor (UDF 2.3.2).
pub fn file_set(block: u32, label: &PyStr, root_block: u32, date: &Date) -> Vec<u8> {
    let mut buf = vec![0u8; 512];
    put(&mut buf, 16, &udf_timestamp(date));
    put_u16(&mut buf, 28, 3);
    put_u16(&mut buf, 30, 3);
    put_u32(&mut buf, 32, 1);
    put_u32(&mut buf, 36, 1);
    put(&mut buf, 48, &charspec());
    put(&mut buf, 112, &dstring(label, 128));
    put(&mut buf, 240, &charspec());
    put(&mut buf, 304, &dstring(label, 32));
    put_u32(&mut buf, 400, SECTOR as u32);
    put_u32(&mut buf, 404, root_block);
    put(&mut buf, 416, &domain_id(UDF_REVISION));
    tag(buf, TAG_FILE_SET, block)
}

/// The identifier bytes of a File Identifier Descriptor (`None` is the parent entry).
pub(crate) fn fid_ident(name: Option<&PyStr>, hint: bool) -> Result<Vec<u8>> {
    let ident = name.map(cs0).unwrap_or_default();
    if ident.len() > 255 {
        let msg = format!("file name too long for UDF: {}", name.unwrap().repr());
        return if hint {
            udf_hint(msg, "UDF allows 254 Latin-1 or 127 other characters")
        } else {
            udf(msg)
        };
    }
    Ok(ident)
}

pub(crate) fn fid_len(ident: &[u8]) -> u64 {
    ((38 + ident.len() + 3) & !3) as u64
}

/// ECMA-167 4/14.4 File Identifier Descriptor, padded to 4 bytes; the ICB
/// long_ad carries the UDF unique id and partition reference `partition`.
pub(crate) fn file_identifier_with(block: u32, ident: &[u8], characteristics: u8, icb_block: u32,
                                   partition_ref: u16, unique_id: u64, version: u16) -> Vec<u8> {
    let mut buf = vec![0u8; fid_len(ident) as usize];
    put_u16(&mut buf, 16, 1);
    buf[18] = characteristics;
    buf[19] = ident.len() as u8;
    put_u32(&mut buf, 20, SECTOR as u32);
    put_u32(&mut buf, 24, icb_block);
    put_u16(&mut buf, 28, partition_ref);
    put_u16(&mut buf, 30, 0);
    put_u32(&mut buf, 32, (unique_id & 0xFFFF_FFFF) as u32);
    put_u16(&mut buf, 36, 0);
    put(&mut buf, 38, ident);
    tagged(buf, TAG_FILE_IDENTIFIER, version, block)
}

/// ECMA-167 4/14.4 File Identifier Descriptor (UDF 1.02).
pub fn file_identifier(block: u32, name: Option<&PyStr>, characteristics: u8, icb_block: u32,
                       unique_id: u64) -> Result<Vec<u8>> {
    let ident = fid_ident(name, true)?;
    Ok(file_identifier_with(block, &ident, characteristics, icb_block, 0, unique_id,
                            DESCRIPTOR_VERSION))
}

/// The extents (bytes, first block) of `size` bytes from `block`, at most
/// `most` bytes each.
pub(crate) fn extents(size: u64, mut block: u64, most: u64) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    let mut remaining = size;
    while remaining > 0 {
        let chunk = remaining.min(most);
        out.push((chunk as u32, block as u32));
        block += chunk / SECTOR;
        remaining -= chunk;
    }
    out
}

/// ECMA-167 4/14.9 File Entry: the fields both UDF versions fill alike.
/// `ads` are the allocation descriptors, `ad_type` the ICB flag bits 0-2.
#[allow(clippy::too_many_arguments)]
pub(crate) fn file_entry_with(block: u32, is_dir: bool, size: u64, ads: &[u8], ad_type: u16,
                              unique_id: u64, link_count: u16, date: &Date, version: u16)
                              -> Result<Vec<u8>> {
    if 176 + ads.len() > SECTOR as usize {
        return udf("file too large for one UDF File Entry");
    }
    let mut buf = vec![0u8; 176 + ads.len()];
    icb_tag(&mut buf, if is_dir { FILE_TYPE_DIRECTORY } else { FILE_TYPE_FILE }, ad_type);
    put_u32(&mut buf, 36, UID_NONE);
    put_u32(&mut buf, 40, UID_NONE);
    put_u32(&mut buf, 44, if is_dir { PERM_DIRECTORY } else { PERM_FILE });
    put_u16(&mut buf, 48, link_count);
    put_u64(&mut buf, 56, size);
    put_u64(&mut buf, 64, sectors(size));
    let stamp = udf_timestamp(date);
    for off in [72, 84, 96] {
        put(&mut buf, off, &stamp);
    }
    put_u32(&mut buf, 108, 1);
    put(&mut buf, 128, &impl_id());
    put_u64(&mut buf, 160, unique_id);
    put_u32(&mut buf, 168, 0);
    put_u32(&mut buf, 172, ads.len() as u32);
    put(&mut buf, 176, ads);
    Ok(tagged(buf, TAG_FILE_ENTRY, version, block))
}

/// The ICB tag (ECMA-167 4/14.6) of a (extended) file entry.
pub(crate) fn icb_tag(buf: &mut [u8], file_type: u8, ad_type: u16) {
    put_u32(buf, 16, 0);
    put_u16(buf, 20, ICB_STRATEGY);
    put_u16(buf, 22, 0);
    put_u16(buf, 24, 1);
    buf[26] = 0;
    buf[27] = file_type;
    put_u16(buf, 34, ICB_FLAGS | ad_type);
}

/// ECMA-167 4/14.9 File Entry with short_ad allocation descriptors (one per
/// extent of at most MAX_EXTENT bytes; none for an empty file).
pub fn file_entry(block: u32, is_dir: bool, size: u64, data_block: u64, unique_id: u64,
                  link_count: u16, date: &Date) -> Result<Vec<u8>> {
    let mut ads = Vec::new();
    for (n, b) in extents(size, data_block, MAX_EXTENT) {
        ads.extend_from_slice(&n.to_le_bytes());
        ads.extend_from_slice(&b.to_le_bytes());
    }
    file_entry_with(block, is_dir, size, &ads, 0, unique_id, link_count, date, DESCRIPTOR_VERSION)
}

// ==============================================================================
// ISO 9660 structures
// ==============================================================================

fn both16(v: u16) -> [u8; 4] {
    let (l, b) = (v.to_le_bytes(), v.to_be_bytes());
    [l[0], l[1], b[0], b[1]]
}

fn both32(v: u32) -> [u8; 8] {
    let (l, b) = (v.to_le_bytes(), v.to_be_bytes());
    [l[0], l[1], l[2], l[3], b[0], b[1], b[2], b[3]]
}

/// ISO 9660 9.1.5 recording date: 7 bytes, offset in 15-minute units.
pub fn iso_dir_date(date: &Date) -> [u8; 7] {
    let (t, offset) = date.local();
    [(t.year - 1900) as u8, t.month as u8, t.day as u8, t.hour as u8, t.minute as u8,
     t.second as u8, offset.div_euclid(15) as i8 as u8]
}

/// ISO 9660 8.4.26.1 date: 16 digits (hundredths last) + offset byte.
pub fn iso_volume_date(date: &Date) -> Vec<u8> {
    let (t, offset) = date.local();
    let mut out = format!("{:04}{:02}{:02}{:02}{:02}{:02}{:02}", t.year, t.month, t.day, t.hour,
                          t.minute, t.second, t.microsecond / 10000).into_bytes();
    out.push(offset.div_euclid(15) as i8 as u8);
    out
}

/// ISO 9660 9.1 directory record; `ident` b"\0" is ".", b"\1" is "..".
pub fn iso_directory_record(ident: &[u8], sector: u32, size: u32, is_dir: bool, date: &Date)
                            -> Vec<u8> {
    let length = 33 + ident.len() + if ident.len() % 2 == 1 { 0 } else { 1 };
    let mut r = Vec::with_capacity(length);
    r.push(length as u8);
    r.push(0);
    r.extend_from_slice(&both32(sector));
    r.extend_from_slice(&both32(size));
    r.extend_from_slice(&iso_dir_date(date));
    r.extend_from_slice(&[if is_dir { 2 } else { 0 }, 0, 0]);
    r.extend_from_slice(&both16(1));
    r.push(ident.len() as u8);
    r.extend_from_slice(ident);
    r.resize(length, 0);
    r
}

/// ISO 9660 8.4 Primary Volume Descriptor.
pub fn iso_primary_volume(label: &str, volume_sectors: u32, path_table_size: u32, l_table: u32,
                          m_table: u32, root_record: &[u8], date: &Date) -> Vec<u8> {
    let mut buf = vec![0u8; SECTOR as usize];
    put(&mut buf, 0, b"\x01CD001\x01");
    put(&mut buf, 8, &[b' '; 32]);
    let mut name = label.as_bytes().to_vec();
    name.resize(32.max(name.len()), b' ');
    put(&mut buf, 40, &name[..32]);
    put(&mut buf, 80, &both32(volume_sectors));
    put(&mut buf, 120, &both16(1));
    put(&mut buf, 124, &both16(1));
    put(&mut buf, 128, &both16(SECTOR as u16));
    put(&mut buf, 132, &both32(path_table_size));
    put_u32(&mut buf, 140, l_table);
    put_u32(&mut buf, 144, 0);
    put(&mut buf, 148, &m_table.to_be_bytes());
    put(&mut buf, 152, &0u32.to_be_bytes());
    put(&mut buf, 156, root_record);
    put(&mut buf, 190, &[b' '; 512]);
    let mut app = b"UDFKIT".to_vec();
    app.resize(128, b' ');
    put(&mut buf, 574, &app);
    put(&mut buf, 702, &[b' '; 111]);
    let vd = iso_volume_date(date);
    put(&mut buf, 813, &vd);
    put(&mut buf, 830, &vd);
    let mut none = vec![b'0'; 16];
    none.push(0);
    put(&mut buf, 847, &none);
    put(&mut buf, 864, &none);
    buf[881] = 1;
    buf
}

/// ISO 9660 8.3 Volume Descriptor Set Terminator.
pub fn iso_terminator() -> Vec<u8> {
    let mut out = vec![0u8; SECTOR as usize];
    put(&mut out, 0, b"\xffCD001\x01");
    out
}

/// ISO 9660 9.4 path table record.
pub fn path_table_record(ident: &[u8], sector: u32, parent: u16, big_endian: bool) -> Vec<u8> {
    let mut rec = vec![ident.len() as u8, 0];
    if big_endian {
        rec.extend_from_slice(&sector.to_be_bytes());
        rec.extend_from_slice(&parent.to_be_bytes());
    } else {
        rec.extend_from_slice(&sector.to_le_bytes());
        rec.extend_from_slice(&parent.to_le_bytes());
    }
    rec.extend_from_slice(ident);
    if ident.len() % 2 == 1 {
        rec.push(0);
    }
    rec
}

// ==============================================================================
// the file tree
// ==============================================================================

#[derive(Clone, Debug, Default)]
struct Node {
    name: PyStr,
    src: Option<Vec<u8>>,
    is_dir: bool,
    size: u64,
    children: Vec<usize>,
    parent: Option<usize>,
    depth: usize,
    iso_name: (String, Option<String>),
    fe_block: u64,
    dir_bytes: u64,
    unique_id: u64,
    sector: u64,
    iso_sector: u64,
    iso_size: u64,
    number: u64,
}

struct Tree {
    nodes: Vec<Node>,
}

impl Tree {
    fn add(&mut self, name: PyStr, src: Option<Vec<u8>>, is_dir: bool, size: u64,
           parent: Option<usize>) -> usize {
        let depth = parent.map_or(0, |p| self.nodes[p].depth + 1);
        self.nodes.push(Node { name, src, is_dir, size, parent, depth, ..Default::default() });
        self.nodes.len() - 1
    }

    fn path(&self, mut i: usize) -> PyStr {
        let mut parts = Vec::new();
        while let Some(p) = self.nodes[i].parent {
            parts.push(i);
            i = p;
        }
        let mut out = Vec::new();
        for &n in parts.iter().rev() {
            out.push('/' as u32);
            out.extend_from_slice(&self.nodes[n].name.0);
        }
        if out.is_empty() {
            out.push('/' as u32);
        }
        PyStr(out)
    }

    /// Pre-order: this node, then its children's subtrees in order.
    fn walk(&self, i: usize) -> Vec<usize> {
        let mut out = Vec::new();
        let mut stack = vec![i];
        while let Some(n) = stack.pop() {
            out.push(n);
            stack.extend(self.nodes[n].children.iter().rev());
        }
        out
    }
}

/// Order of the VIDEO_TS files on the disc: the VMG, then each title set
/// (IFO, menu VOB, title VOBs 1-9, BUP); anything else last, by name.
pub fn dvd_sort_key(name: &PyStr) -> (u8, u32, u32, PyStr) {
    let s: Vec<u32> = name.0.clone();
    let ascii = |i: usize| s.get(i).copied().unwrap_or(0);
    let is = |at: usize, lit: &str| lit.chars().enumerate().all(|(k, c)| ascii(at + k) == c as u32);
    let ext = |at: usize| -> Option<&str> {
        ["IFO", "VOB", "BUP"].into_iter().find(|e| is(at, e))
    };
    if s.len() == 12 && is(0, "VIDEO_TS.") {
        if let Some(e) = ext(9) {
            let idx = "IVB".find(&e[..1]).unwrap() as u32;
            return (0, 0, idx, PyStr::new());
        }
    }
    let digit = |i: usize| -> Option<u32> {
        let c = ascii(i);
        (0x30..=0x39).contains(&c).then_some(c - 0x30)
    };
    if s.len() == 12 && is(0, "VTS_") && ascii(6) == '_' as u32 && ascii(8) == '.' as u32 {
        if let (Some(a), Some(b), Some(part), Some(e)) = (digit(4), digit(5), digit(7), ext(9)) {
            let vts = a * 10 + b;
            if vts >= 1 && (e == "VOB" || part == 0) {
                let slot = match e {
                    "IFO" => 0,
                    "BUP" => 11,
                    _ => 1 + part,
                };
                return (1, vts, slot, PyStr::new());
            }
        }
    }
    (2, 0, 0, name.clone())
}

fn is_83(name: &PyStr) -> bool {
    // ([A-Z0-9_]{1,8})(?:\.([A-Z0-9_]{0,3}))?
    let d = |c: u32| matches!(c, 0x41..=0x5A | 0x30..=0x39 | 0x5F);
    let s = &name.0;
    let base = s.iter().take_while(|&&c| d(c)).count();
    if base == 0 || base > 8 {
        return false;
    }
    if base == s.len() {
        return true;
    }
    if s[base] != '.' as u32 {
        return false;
    }
    let ext = &s[base + 1..];
    ext.len() <= 3 && ext.iter().all(|&c| d(c))
}

fn os_err(path: &[u8], e: &std::io::Error) -> Error {
    Error::Udf(crate::error::UdfError::new(format!("cannot read {}: {}", PyStr::from_bytes(path),
                                                   strerror(e))))
}

fn scan_dir(tree: &mut Tree, node: usize, path: &[u8], skip: Option<&[u8]>, in_video_ts: bool)
            -> Result<()> {
    let entries = paths::scandir_sorted(path).map_err(|e| os_err(path, &e))?;
    for e in entries {
        if e.name.starts_with_char('.') || skip.is_some_and(|s| paths::realpath(&e.path) == s) {
            continue;
        }
        let child;
        if e.is_dir {
            if in_video_ts {
                return udf(format!("VIDEO_TS must contain only files, found folder {}",
                                   e.name.repr()));
            }
            child = tree.add(e.name.clone(), Some(e.path.clone()), true, 0, Some(node));
            if tree.nodes[child].depth >= ISO_MAX_DEPTH {
                return udf_hint(
                    format!("{} is nested too deeply for ISO 9660", tree.path(child)),
                    format!("ISO 9660 allows {ISO_MAX_DEPTH} directory levels including the root"));
            }
            let vts = tree.nodes[node].parent.is_none() && e.name.eq_str("VIDEO_TS");
            scan_dir(tree, child, &e.path, skip, vts)?;
        } else if e.is_file {
            let size = e.size;
            let name = if in_video_ts { e.name.upper() } else { e.name.clone() };
            child = tree.add(name.clone(), Some(e.path.clone()), false, size, Some(node));
            if in_video_ts {
                if !is_83(&name) {
                    return udf_hint(format!("VIDEO_TS/{} is not an 8.3 file name", e.name),
                                    "DVD-Video files are named like VTS_01_1.VOB");
                }
                if size > DVD_FILE_LIMIT {
                    return udf(format!(
                        "VIDEO_TS/{} is {size} bytes; DVD-Video files must not exceed 1 GiB \
                         ({DVD_FILE_LIMIT} bytes)", e.name));
                }
            } else if size > ISO_FILE_LIMIT {
                return udf(format!("{} is too large for ISO 9660 (4 GiB limit)", tree.path(child)));
            }
        } else {
            continue;
        }
        tree.nodes[node].children.push(child);
    }
    if in_video_ts {
        let names: Vec<PyStr> = tree.nodes[node].children.iter()
            .map(|&c| tree.nodes[c].name.clone()).collect();
        let mut seen = HashSet::new();
        let mut dup: Vec<PyStr> = names.iter().filter(|n| !seen.insert(*n)).cloned().collect();
        if !dup.is_empty() {
            dup.sort();
            dup.dedup();
            return udf(format!("VIDEO_TS has names differing only in case: {}", repr_list(&dup)));
        }
        let mut children = tree.nodes[node].children.clone();
        children.sort_by_cached_key(|&c| dvd_sort_key(&tree.nodes[c].name));
        tree.nodes[node].children = children;
    }
    Ok(())
}

/// Read `src_dir` into a tree: VIDEO_TS, AUDIO_TS (empty if absent), then
/// the other entries by name.
fn scan_tree(src_dir: &[u8], skip: Option<&[u8]>) -> Result<Tree> {
    let video = paths::join(src_dir, b"VIDEO_TS");
    if !paths::isdir(&video) {
        return udf(format!("{} has no VIDEO_TS directory", PyStr::from_bytes(src_dir)));
    }
    let mut tree = Tree { nodes: Vec::new() };
    let root = tree.add(PyStr::new(), Some(src_dir.to_vec()), true, 0, None);
    scan_dir(&mut tree, root, src_dir, skip, false)?;
    let find = |tree: &Tree, name: &str| {
        tree.nodes[root].children.iter().rev().copied().find(|&c| tree.nodes[c].name.eq_str(name))
    };
    let vts = match find(&tree, "VIDEO_TS") {
        Some(v) => v,
        None => return Err(Error::Uncaught("KeyError: 'VIDEO_TS'".into())),
    };
    let ats = match find(&tree, "AUDIO_TS") {
        Some(a) if tree.nodes[a].is_dir => a,
        Some(_) => {
            return udf(format!("{}/AUDIO_TS is not a directory", PyStr::from_bytes(src_dir)))
        }
        None => tree.add(PyStr::from("AUDIO_TS"), None, true, 0, Some(root)),
    };
    let rest: Vec<usize> = tree.nodes[root].children.iter().copied()
        .filter(|&c| !tree.nodes[c].name.eq_str("VIDEO_TS") && !tree.nodes[c].name.eq_str("AUDIO_TS"))
        .collect();
    let mut children = vec![vts, ats];
    children.extend(rest);
    tree.nodes[root].children = children;
    Ok(tree)
}

// --- ISO 9660 names --------------------------------------------------------------

fn iso_clean(part: &[u32]) -> String {
    let mut ascii = String::new();
    for &c in part {
        nfkd_ascii(c, &mut ascii);
    }
    ascii.to_ascii_uppercase()
        .chars()
        .map(|c| if c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_' { c } else { '_' })
        .collect()
}

/// (base, ext) of the level-1 mapping of `name` (before collision fixes).
fn iso_parts(name: &PyStr, is_dir: bool) -> (String, Option<String>) {
    let s = &name.0;
    let (base, ext): (&[u32], Option<&[u32]>) = if is_dir {
        (s, None)
    } else if s.len() > 1 && s[1..].contains(&('.' as u32)) {
        let i = s.iter().rposition(|&c| c == '.' as u32).unwrap();
        (&s[..i], Some(&s[i + 1..]))
    } else {
        (s, Some(&[]))
    };
    let mut b = iso_clean(base);
    b.truncate(8);
    if b.is_empty() {
        b.push('_');
    }
    let e = ext.map(|e| {
        let mut e = iso_clean(e);
        e.truncate(3);
        e
    });
    (b, e)
}

fn iso_valid(name: &PyStr, is_dir: bool) -> bool {
    if is_dir {
        let n = name.len();
        (1..=8).contains(&n) && name.0.iter().all(|&c| matches!(c, 0x41..=0x5A | 0x30..=0x39 | 0x5F))
    } else {
        is_83(name) && name.0.contains(&('.' as u32))
    }
}

/// Give each child of `dir` a unique ISO 9660 level-1 name. Names that are
/// already valid keep it; the others are mapped.
fn assign_iso_names(tree: &mut Tree, dir: usize) {
    let mut taken: HashSet<(String, Option<String>)> = HashSet::new();
    let children = tree.nodes[dir].children.clone();
    let (valid, others): (Vec<usize>, Vec<usize>) = children.iter()
        .partition(|&&c| iso_valid(&tree.nodes[c].name, tree.nodes[c].is_dir));
    for c in valid {
        let n = &tree.nodes[c];
        let s = n.name.to_string_lossy();
        let (base, ext) = match s.split_once('.') {
            Some((b, e)) => (b.to_string(), e.to_string()),
            None => (s.clone(), String::new()),
        };
        let iso = (base, if n.is_dir { None } else { Some(ext) });
        taken.insert(iso.clone());
        tree.nodes[c].iso_name = iso;
    }
    for c in others {
        let (name, is_dir) = (tree.nodes[c].name.clone(), tree.nodes[c].is_dir);
        let (mut base, ext) = iso_parts(&name, is_dir);
        let mut n = 0;
        while taken.contains(&(base.clone(), ext.clone())) {
            n += 1;
            let sfx = format!("_{n}");
            let mut b = iso_parts(&name, is_dir).0;
            b.truncate(8usize.saturating_sub(sfx.len()));
            base = b + &sfx;
        }
        let iso = (base, ext);
        taken.insert(iso.clone());
        tree.nodes[c].iso_name = iso;
    }
}

fn iso_ident(n: &Node) -> Vec<u8> {
    let (base, ext) = &n.iso_name;
    if n.is_dir {
        base.as_bytes().to_vec()
    } else {
        format!("{base}.{};1", ext.as_deref().unwrap_or("")).into_bytes()
    }
}

fn iso_path(tree: &Tree, mut i: usize) -> String {
    let mut parts = Vec::new();
    while let Some(p) = tree.nodes[i].parent {
        parts.push(String::from_utf8(iso_ident(&tree.nodes[i])).unwrap());
        i = p;
    }
    parts.reverse();
    format!("/{}", parts.join("/"))
}

// ==============================================================================
// VIDEO_TS placement from the IFO files
// ==============================================================================

enum Ifo {
    Vmg { last_sector: u32, menu_vobs: u32, vts_start: HashMap<u8, u32> },
    Vts { last_sector: u32, menu_vobs: u32, title_vobs: u32 },
}

fn read_upto(f: &mut File, n: usize) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(n);
    f.take(n as u64).read_to_end(&mut buf)?;
    Ok(buf)
}

fn be32(b: &[u8], off: usize) -> u32 {
    u32::from_be_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

/// The IFO header fields that place files, or None if the file is not an
/// IFO of that kind (see the Python `_read_ifo`).
fn read_ifo(path: &[u8], vmg: bool) -> Result<Option<Ifo>> {
    let magic: &[u8] = if vmg { b"DVDVIDEO-VMG" } else { b"DVDVIDEO-VTS" };
    let inner = || -> std::io::Result<Result<Option<Ifo>>> {
        let mut f = File::open(paths::os(path))?;
        let head = read_upto(&mut f, SECTOR as usize)?;
        if head.len() < 12 || &head[..12] != magic || head.len() < 0xC8 {
            return Ok(Ok(None));
        }
        let (last, menu, c4) = (be32(&head, 0x0C), be32(&head, 0xC0), be32(&head, 0xC4));
        if !vmg {
            return Ok(Ok(Some(Ifo::Vts { last_sector: last, menu_vobs: menu, title_vobs: c4 })));
        }
        // TT_SRPT: u16 title count, 6 bytes, then 12-byte entries with the
        // title set number at +6 and its start sector at +8
        use std::io::{Seek, SeekFrom};
        f.seek(SeekFrom::Start(c4 as u64 * SECTOR))?;
        let tt = read_upto(&mut f, SECTOR as usize)?;
        let mut starts = HashMap::new();
        let count = if tt.len() >= 8 { u16::from_be_bytes([tt[0], tt[1]]) as i64 } else { 0 };
        let end = (8 + 12 * count).min(tt.len() as i64 - 11);
        let mut off = 8i64;
        while off < end {
            let o = off as usize;
            let (vts, start) = (tt[o + 6], be32(&tt, o + 8));
            if *starts.entry(vts).or_insert(start) != start {
                return Ok(udf(format!("VIDEO_TS.IFO gives two start sectors for title set {vts}")));
            }
            off += 12;
        }
        Ok(Ok(Some(Ifo::Vmg { last_sector: last, menu_vobs: menu, vts_start: starts })))
    };
    match inner() {
        Ok(r) => r,
        Err(e) => Err(os_err(path, &e)),
    }
}

struct Layout {
    placed: Vec<(usize, i64)>,
    pos: i64,
}

impl Layout {
    fn place(&mut self, tree: &Tree, files: &mut HashMap<PyStr, usize>, name: &str,
             at: Option<i64>, why: &str) -> Result<()> {
        let Some(node) = files.remove(&PyStr::from(name)) else {
            return Ok(());
        };
        let at = at.unwrap_or(self.pos);
        if at < self.pos {
            return udf_hint(
                format!("VIDEO_TS/{name} must start at sector {at} of the DVD ({why}), but the \
                         files before it need {} sectors", self.pos),
                "the IFO files do not match the VOB sizes; author the disc again");
        }
        self.placed.push((node, at));
        self.pos = at + sectors(tree.nodes[node].size) as i64;
        Ok(())
    }
}

/// Sector offsets (relative to VIDEO_TS.IFO) for the files of VIDEO_TS, in
/// disc order: ([(node, offset)], total sectors, ifo_layout_used).
#[allow(clippy::type_complexity)]
fn video_ts_layout(tree: &Tree, video_ts: usize) -> Result<(Vec<(usize, i64)>, i64, bool)> {
    let mut files: HashMap<PyStr, usize> = tree.nodes[video_ts].children.iter()
        .map(|&c| (tree.nodes[c].name.clone(), c)).collect();
    let mut l = Layout { placed: Vec::new(), pos: 0 };
    let mut used_ifo = false;
    let bup_at = |files: &HashMap<PyStr, usize>, last: u32, name: &str| -> Option<i64> {
        files.get(&PyStr::from(name))
            .map(|&n| last as i64 + 1 - sectors(tree.nodes[n].size) as i64)
    };
    let vmg = match files.get(&PyStr::from("VIDEO_TS.IFO")) {
        Some(&n) => read_ifo(tree.nodes[n].src.as_ref().unwrap(), true)?,
        None => None,
    };
    l.place(tree, &mut files, "VIDEO_TS.IFO", Some(0), "")?;
    let mut vts_start = HashMap::new();
    if let Some(Ifo::Vmg { last_sector, menu_vobs, vts_start: starts }) = &vmg {
        used_ifo = true;
        vts_start = starts.clone();
        let menu = (*menu_vobs != 0).then_some(*menu_vobs as i64);
        l.place(tree, &mut files, "VIDEO_TS.VOB", menu, "vmgm_vobs in VIDEO_TS.IFO")?;
        let bup = bup_at(&files, *last_sector, "VIDEO_TS.BUP");
        l.place(tree, &mut files, "VIDEO_TS.BUP", bup, "vmg_last_sector in VIDEO_TS.IFO")?;
    } else {
        l.place(tree, &mut files, "VIDEO_TS.VOB", None, "")?;
        l.place(tree, &mut files, "VIDEO_TS.BUP", None, "")?;
    }
    let mut title_sets: Vec<u32> = files.keys()
        .map(dvd_sort_key).filter(|k| k.0 == 1).map(|k| k.1).collect();
    title_sets.sort();
    title_sets.dedup();
    for vts in title_sets {
        let ifo_name = format!("VTS_{vts:02}_0.IFO");
        let start = if vmg.is_some() {
            u8::try_from(vts).ok().and_then(|v| vts_start.get(&v)).map(|&s| s as i64)
        } else {
            None
        };
        if !files.contains_key(&PyStr::from(ifo_name.as_str())) {
            return udf(format!("VIDEO_TS has files of title set {vts} but no {ifo_name}"));
        }
        l.place(tree, &mut files, &ifo_name, start,
                &format!("title set {vts} start sector in VIDEO_TS.IFO"))?;
        let (ifo_node, base) = *l.placed.last().unwrap();
        let info = read_ifo(tree.nodes[ifo_node].src.as_ref().unwrap(), false)?;
        if let Some(Ifo::Vts { last_sector, menu_vobs, title_vobs }) = info {
            used_ifo = true;
            let menu = (menu_vobs != 0).then_some(base + menu_vobs as i64);
            l.place(tree, &mut files, &format!("VTS_{vts:02}_0.VOB"), menu,
                    &format!("vtsm_vobs in {ifo_name}"))?;
            for part in 1..10 {
                let at = (part == 1 && title_vobs != 0).then_some(base + title_vobs as i64);
                l.place(tree, &mut files, &format!("VTS_{vts:02}_{part}.VOB"), at,
                        &format!("vtstt_vobs in {ifo_name}"))?;
            }
            let bup = format!("VTS_{vts:02}_0.BUP");
            let last = bup_at(&files, last_sector, &bup);
            l.place(tree, &mut files, &bup, last.map(|v| base + v),
                    &format!("vts_last_sector in {ifo_name}"))?;
        } else {
            for part in 0..10 {
                l.place(tree, &mut files, &format!("VTS_{vts:02}_{part}.VOB"), None, "")?;
            }
            l.place(tree, &mut files, &format!("VTS_{vts:02}_0.BUP"), None, "")?;
        }
    }
    for &c in &tree.nodes[video_ts].children {
        let name = &tree.nodes[c].name;
        if files.contains_key(name) {
            let s = name.to_string_lossy();
            l.place(tree, &mut files, &s, None, "")?;
        }
    }
    Ok((l.placed, l.pos, used_ifo))
}

// ==============================================================================
// the writer
// ==============================================================================

/// Options of [`write_image`] beyond the source, output and label.
#[derive(Default)]
pub struct Options<'a> {
    /// The date every structure is stamped with; `None` is now (UTC).
    pub date: Option<Date>,
    /// Called with the fraction written, from 0.0 to 1.0.
    pub on_progress: Option<&'a mut dyn FnMut(f64)>,
    /// Empty sectors before VIDEO_TS (to put a layer break on an ECC block).
    pub shift: u64,
    /// The UDF volume name in place of the label (see `validate_udf_label`).
    pub udf_label: Option<PyStr>,
    /// End the image on an ECC block (its sectors a multiple of 16).
    pub ecc: bool,
}

/// What [`write_image`] returns (the Python statistics dict).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stats {
    pub path: PyStr,
    pub sectors: u64,
    pub bytes: u64,
    pub files: usize,
    pub directories: usize,
    pub label: String,
    pub udf_volume: PyStr,
    pub udf_logical: PyStr,
    pub ifo_layout: bool,
    pub partition_start: u64,
    pub data_start: u64,
    /// (path, first sector, bytes) of every file, in tree order.
    pub extents: Vec<(PyStr, u64, u64)>,
    /// (path, ISO 9660 path) of every file and directory but the root.
    pub iso_names: Vec<(PyStr, String)>,
}

struct Plan {
    dirs: Vec<usize>,
    files: Vec<usize>,
    ordered: Vec<usize>,
    data: Vec<(usize, u64)>,
    path_table_size: u64,
    l_table: u64,
    m_table: u64,
    data_start: u64,
    end: u64,
    total: u64,
    next_unique_id: u64,
    ifo_layout: bool,
}

/// Write a UDF 1.02 + ISO 9660 DVD-Video image of `src_dir` to `out_path`
/// (both given as the bytes of their paths). See the Python
/// `udfkit.dvd.write_image`.
pub fn write_image(src_dir: &[u8], out_path: &[u8], label: &PyStr, opts: Options) -> Result<Stats> {
    let label = validate_label(label)?;
    let label_s = PyStr::from(label.as_str());
    let udf_name = match &opts.udf_label {
        None => label_s.clone(),
        Some(u) => validate_udf_label(u)?,
    };
    let date = opts.date.unwrap_or_else(Date::now_utc);
    if !(1970..=2155).contains(&date.year) {
        return udf(format!("date {date} is out of range for ISO 9660 (1970-2155)"));
    }
    let out_path = paths::abspath(out_path);
    let skip = paths::realpath(&out_path);
    let mut tree = scan_tree(src_dir, Some(&skip))?;
    let plan = plan(&mut tree, &date, opts.shift, opts.ecc)?;
    let mut on_progress = opts.on_progress;
    if let Err(e) = write(&tree, &plan, &out_path, &label, &date, &mut on_progress, &udf_name) {
        let _ = std::fs::remove_file(paths::os(&out_path));
        return Err(e);
    }
    let all = tree.walk(0);
    let files: Vec<usize> = all.iter().copied().filter(|&n| !tree.nodes[n].is_dir).collect();
    Ok(Stats {
        path: PyStr::from_bytes(&out_path),
        sectors: plan.total,
        bytes: plan.total * SECTOR,
        files: files.len(),
        directories: all.len() - files.len(),
        label: label.clone(),
        udf_volume: dstring_text(&dstring(&label_s, 32)),
        udf_logical: udf_name,
        ifo_layout: plan.ifo_layout,
        partition_start: PARTITION_START,
        data_start: plan.data_start,
        extents: files.iter()
            .map(|&n| (tree.path(n), tree.nodes[n].sector, tree.nodes[n].size)).collect(),
        iso_names: all.iter().copied().filter(|&n| n != 0)
            .map(|n| (tree.path(n), iso_path(&tree, n))).collect(),
    })
}

/// Where an image of `src_dir` would put VIDEO_TS: (sector of VIDEO_TS.IFO,
/// total sectors); nothing is written.
pub fn plan_image(src_dir: &[u8], ecc: bool) -> Result<(u64, u64)> {
    let mut tree = scan_tree(src_dir, None)?;
    let p = plan(&mut tree, &Date::utc(2000, 1, 1, 0, 0, 0), 0, ecc)?;
    Ok((p.data_start, p.total))
}

fn plan(tree: &mut Tree, date: &Date, shift: u64, ecc: bool) -> Result<Plan> {
    let all = tree.walk(0);
    let dirs: Vec<usize> = all.iter().copied().filter(|&n| tree.nodes[n].is_dir).collect();
    let files: Vec<usize> = all.iter().copied().filter(|&n| !tree.nodes[n].is_dir).collect();

    // UDF directories: File Entry followed by the File Identifier Descriptors
    let mut block = 2u64;
    let mut uid = FIRST_UNIQUE_ID;
    for &d in &dirs {
        if d == 0 {
            tree.nodes[d].unique_id = 0;
        } else {
            tree.nodes[d].unique_id = uid;
            uid += 1;
        }
        let mut bytes = fid_len(&[]);
        for &c in &tree.nodes[d].children {
            bytes += fid_len(&fid_ident(Some(&tree.nodes[c].name), true)?);
        }
        tree.nodes[d].dir_bytes = bytes;
        tree.nodes[d].fe_block = block;
        block += 1 + sectors(bytes);
    }
    for &f in &files {
        tree.nodes[f].unique_id = uid;
        uid += 1;
        tree.nodes[f].fe_block = block;
        block += 1;
    }
    let mut sector = PARTITION_START + block;

    // ISO 9660: names, path table (level, parent number, name), directories
    for &d in &dirs {
        assign_iso_names(tree, d);
    }
    let mut ordered = vec![0usize];
    let mut i = 0;
    while i < ordered.len() {
        let d = ordered[i];
        tree.nodes[d].number = i as u64 + 1;
        let mut subs: Vec<usize> = tree.nodes[d].children.iter().copied()
            .filter(|&c| tree.nodes[c].is_dir).collect();
        subs.sort_by(|&a, &b| tree.nodes[a].iso_name.0.cmp(&tree.nodes[b].iso_name.0));
        ordered.extend(subs);
        i += 1;
    }
    let path_table_size: u64 = ordered.iter()
        .map(|&d| path_table_record(&pt_ident(tree, d), 0, 0, false).len() as u64).sum();
    let mut path_blocks = sectors(path_table_size);
    path_blocks += path_blocks & 1; // even, as genisoimage
    let (l_table, m_table) = (sector, sector + path_blocks);
    sector += 2 * path_blocks;
    for &d in &ordered {
        let size = pack_records(&iso_records(tree, d, date)).len() as u64;
        tree.nodes[d].iso_size = size;
        tree.nodes[d].iso_sector = sector;
        sector += size / SECTOR;
    }

    // file data: VIDEO_TS by the IFOs, then everything else in tree order
    let data_start = sector;
    let video_ts = tree.nodes[0].children[0];
    let (placed, vts_len, ifo_layout) = video_ts_layout(tree, video_ts)?;
    let mut data: Vec<(usize, u64)> = placed.iter()
        .map(|&(n, off)| (n, (data_start + shift) as i64 + off))
        .map(|(n, s)| (n, s as u64)).collect();
    let mut sector = ((data_start + shift) as i64 + vts_len) as u64;
    for &f in &files {
        if tree.nodes[f].parent == Some(video_ts) {
            continue;
        }
        data.push((f, sector));
        sector += sectors(tree.nodes[f].size);
    }
    for &(n, s) in &data {
        tree.nodes[n].sector = s;
    }
    let end = sector;
    let mut total = end + TAIL_SECTORS;
    if ecc {
        total += (ECC_SECTORS - total % ECC_SECTORS) % ECC_SECTORS;
    }
    Ok(Plan { dirs, files, ordered, data, path_table_size, l_table, m_table, data_start, end,
              total, next_unique_id: uid, ifo_layout })
}

fn pt_ident(tree: &Tree, d: usize) -> Vec<u8> {
    if tree.nodes[d].parent.is_none() {
        vec![0]
    } else {
        iso_ident(&tree.nodes[d])
    }
}

/// Directory records in ISO 9660 9.3 order: by name, then extension.
fn iso_children(tree: &Tree, d: usize) -> Vec<usize> {
    let mut c = tree.nodes[d].children.clone();
    c.sort_by(|&a, &b| {
        let ka = (&tree.nodes[a].iso_name.0, tree.nodes[a].iso_name.1.as_deref().unwrap_or(""));
        let kb = (&tree.nodes[b].iso_name.0, tree.nodes[b].iso_name.1.as_deref().unwrap_or(""));
        ka.cmp(&kb)
    });
    c
}

/// The records of directory `d` (sizes and sectors as far as known).
fn iso_records(tree: &Tree, d: usize, date: &Date) -> Vec<Vec<u8>> {
    let n = &tree.nodes[d];
    let parent = &tree.nodes[n.parent.unwrap_or(d)];
    let mut recs = vec![
        iso_directory_record(b"\0", n.iso_sector as u32, n.iso_size as u32, true, date),
        iso_directory_record(b"\x01", parent.iso_sector as u32, parent.iso_size as u32, true, date),
    ];
    for c in iso_children(tree, d) {
        let cn = &tree.nodes[c];
        if cn.is_dir {
            recs.push(iso_directory_record(&iso_ident(cn), cn.iso_sector as u32,
                                           cn.iso_size as u32, true, date));
        } else {
            recs.push(iso_directory_record(&iso_ident(cn), cn.sector as u32, cn.size as u32,
                                           false, date));
        }
    }
    recs
}

/// Lay records out in sectors; a record never crosses a sector boundary.
fn pack_records(recs: &[Vec<u8>]) -> Vec<u8> {
    let s = SECTOR as usize;
    let mut out: Vec<u8> = Vec::new();
    for r in recs {
        let room = s - out.len() % s;
        if r.len() > room {
            out.resize(out.len() + room, 0);
        }
        out.extend_from_slice(r);
    }
    let pad = (s - out.len() % s) % s;
    out.resize(out.len() + pad, 0);
    out
}

/// Counts the bytes written and reports progress.
pub(crate) struct Sink<'a, 'b> {
    pub out: File,
    pub done: u64,
    pub total: u64,
    pub on_progress: &'a mut Option<&'b mut dyn FnMut(f64)>,
}

impl Sink<'_, '_> {
    pub fn create<'a, 'b>(path: &[u8], total: u64,
                          on_progress: &'a mut Option<&'b mut dyn FnMut(f64)>)
                          -> Result<Sink<'a, 'b>> {
        let p = PyStr::from_bytes(path);
        let out = File::create(paths::os(path)).map_err(|e| uncaught_os(&e, Some(&p)))?;
        Ok(Sink { out, done: 0, total, on_progress })
    }

    pub fn progress(&mut self, n: u64) {
        self.done += n;
        if let Some(f) = self.on_progress.as_mut() {
            f((self.done as f64 / self.total as f64).min(1.0));
        }
    }

    pub fn write(&mut self, data: &[u8]) -> Result<()> {
        self.out.write_all(data).map_err(|e| uncaught_os(&e, None))
    }

    pub fn zeros(&mut self, mut n: u64) -> Result<()> {
        let zeros = vec![0u8; CHUNK];
        while n > 0 {
            let k = n.min(CHUNK as u64) as usize;
            self.write(&zeros[..k])?;
            n -= k as u64;
        }
        Ok(())
    }

    /// Copy a file's `size` bytes, checking it did not change size since
    /// the scan. Returns the bytes copied (reported to progress per chunk).
    pub fn copy_file(&mut self, src: &[u8], size: u64) -> Result<()> {
        let fail = |e: &std::io::Error| os_err(src, e);
        let mut f = File::open(paths::os(src)).map_err(|e| fail(&e))?;
        let mut remaining = size;
        if self.on_progress.is_none() {
            // the kernel copies (copy_file_range) where it can
            let n = std::io::copy(&mut (&mut f).take(size), &mut self.out).map_err(|e| fail(&e))?;
            remaining -= n;
            self.done += n;
        } else {
            let mut buf = vec![0u8; CHUNK];
            while remaining > 0 {
                let want = remaining.min(CHUNK as u64) as usize;
                let n = f.read(&mut buf[..want]).map_err(|e| fail(&e))?;
                if n == 0 {
                    break;
                }
                self.out.write_all(&buf[..n]).map_err(|e| fail(&e))?;
                remaining -= n as u64;
                self.progress(n as u64);
            }
        }
        let mut extra = [0u8; 1];
        let more = loop {
            match f.read(&mut extra) {
                Ok(n) => break n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(fail(&e)),
            }
        };
        if remaining > 0 || more > 0 {
            return udf(format!("{} changed size while the image was written",
                               PyStr::from_bytes(src)));
        }
        Ok(())
    }

    pub fn check(&mut self, total_bytes: u64) -> Result<()> {
        let pos = std::io::Seek::stream_position(&mut self.out).map_err(|e| uncaught_os(&e, None))?;
        if pos != total_bytes {
            return udf(format!("internal error: wrote {pos} bytes, expected {total_bytes}"));
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn write(tree: &Tree, plan: &Plan, out_path: &[u8], label: &str, date: &Date,
         on_progress: &mut Option<&mut dyn FnMut(f64)>, udf_name: &PyStr) -> Result<()> {
    let total = plan.total;
    let data_start = plan.data_start;
    let mut meta = vec![0u8; (data_start * SECTOR) as usize];
    let mut putm = |sector: u64, data: &[u8]| {
        let off = (sector * SECTOR) as usize;
        if meta.len() < off + data.len() {
            meta.resize(off + data.len(), 0);
        }
        meta[off..off + data.len()].copy_from_slice(data);
    };
    let label_s = PyStr::from(label);
    let p_start = PARTITION_START;
    let p_length = (plan.end - p_start) as u32;
    let root = &tree.nodes[0];

    // ISO 9660 volume descriptors
    let root_record = iso_directory_record(b"\0", root.iso_sector as u32, root.iso_size as u32,
                                           true, date);
    putm(ISO_PVD_SECTOR, &iso_primary_volume(label, total as u32, plan.path_table_size as u32,
                                             plan.l_table as u32, plan.m_table as u32,
                                             &root_record, date));
    putm(ISO_TERMINATOR_SECTOR, &iso_terminator());
    for (i, ident) in [b"BEA01", b"NSR02", b"TEA01"].iter().enumerate() {
        putm(VRS_SECTOR + i as u64, &volume_recognition(*ident));
    }

    // UDF volume descriptor sequences (main and reserve), integrity, anchor
    let vset = volume_set(date, label);
    for base in [MAIN_VDS_SECTOR, RESERVE_VDS_SECTOR] {
        let b = base as u64;
        putm(b, &primary_volume(base, &label_s, &vset, date));
        putm(b + 1, &implementation_use_volume(base + 1, udf_name));
        putm(b + 2, &partition(base + 2, p_start as u32, p_length));
        putm(b + 3, &logical_volume(base + 3, udf_name, LVIS_SECTOR));
        putm(b + 4, &unallocated_space(base + 4));
        putm(b + 5, &terminating(base + 5));
    }
    putm(LVIS_SECTOR as u64, &logical_volume_integrity(
        LVIS_SECTOR, date, plan.next_unique_id, p_length, plan.files.len() as u32,
        plan.dirs.len() as u32));
    putm(LVIS_SECTOR as u64 + 1, &terminating(LVIS_SECTOR + 1));
    putm(ANCHOR_SECTOR as u64, &anchor_pointer(ANCHOR_SECTOR, MAIN_VDS_SECTOR, RESERVE_VDS_SECTOR));

    // UDF partition: file set, directories, file entries
    putm(p_start, &file_set(0, udf_name, root.fe_block as u32, date));
    putm(p_start + 1, &terminating(1));
    for &d in &plan.dirs {
        let n = &tree.nodes[d];
        let links = 1 + n.children.iter().filter(|&&c| tree.nodes[c].is_dir).count() as u16;
        putm(p_start + n.fe_block, &file_entry(n.fe_block as u32, true, n.dir_bytes,
                                               n.fe_block + 1, n.unique_id, links, date)?);
        let first = n.fe_block + 1;
        let parent = &tree.nodes[n.parent.unwrap_or(d)];
        let mut fids = file_identifier(first as u32, None, FID_DIRECTORY | FID_PARENT,
                                       parent.fe_block as u32, parent.unique_id)?;
        for &c in &n.children {
            let cn = &tree.nodes[c];
            let at = first + fids.len() as u64 / SECTOR;
            fids.extend(file_identifier(at as u32, Some(&cn.name),
                                        if cn.is_dir { FID_DIRECTORY } else { 0 },
                                        cn.fe_block as u32, cn.unique_id)?);
        }
        putm(p_start + first, &fids);
    }
    for &f in &plan.files {
        let n = &tree.nodes[f];
        let data_block = if n.size > 0 { n.sector - p_start } else { 0 };
        putm(p_start + n.fe_block, &file_entry(n.fe_block as u32, false, n.size, data_block,
                                               n.unique_id, 1, date)?);
    }

    // ISO 9660 path tables and directories
    for (big, sector) in [(false, plan.l_table), (true, plan.m_table)] {
        let mut table = Vec::new();
        for &d in &plan.ordered {
            let n = &tree.nodes[d];
            let parent = &tree.nodes[n.parent.unwrap_or(d)];
            table.extend(path_table_record(&pt_ident(tree, d), n.iso_sector as u32,
                                           parent.number as u16, big));
        }
        putm(sector, &table);
    }
    for &d in &plan.ordered {
        putm(tree.nodes[d].iso_sector, &pack_records(&iso_records(tree, d, date)));
    }

    // stream everything to the file
    let total_bytes = total * SECTOR;
    if let Some(f) = on_progress.as_mut() {
        f(0.0);
    }
    let mut sink = Sink::create(out_path, total_bytes, on_progress)?;
    sink.write(&meta)?;
    sink.progress(meta.len() as u64);
    let mut pos = data_start;
    let pad = [0u8; SECTOR as usize];
    for &(node, sector) in &plan.data {
        let n = &tree.nodes[node];
        sink.zeros((sector - pos) * SECTOR)?;
        sink.progress((sector - pos) * SECTOR);
        sink.copy_file(n.src.as_ref().unwrap(), n.size)?;
        let p = ((SECTOR - n.size % SECTOR) % SECTOR) as usize;
        sink.write(&pad[..p])?;
        sink.progress(p as u64);
        pos = sector + sectors(n.size);
    }
    sink.zeros((plan.end - pos) * SECTOR)?;
    sink.progress((plan.end - pos) * SECTOR);
    let mut tail = Vec::with_capacity(((total - plan.end) * SECTOR) as usize);
    for s in plan.end..total {
        let mut a = anchor_pointer(s as u32, MAIN_VDS_SECTOR, RESERVE_VDS_SECTOR);
        a.resize(SECTOR as usize, 0);
        tail.extend(a);
    }
    sink.write(&tail)?;
    sink.progress((total - plan.end) * SECTOR);
    sink.check(total_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn descriptors_match_genisoimage() {
        let mut anchor = hex("02000200ce00000001d7f0010001000000800000200000000080000030000000");
        anchor.resize(512, 0);
        assert_eq!(anchor_pointer(256, 32, 48), anchor);
        assert_eq!(unallocated_space(36),
                   hex("07000200b10000006d0f0800240000000400000000000000"));
        let parent = hex("01010200c8000000476218000300000001000a00000800000200000000000000\
                          0000000000000000");
        assert_eq!(file_identifier(3, None, 0x0A, 2, 0).unwrap(), parent);
        let audio = hex("01010200830000006af22000030000000100020900080000040000000000000005\
                         010000000008415544494f5f545300");
        assert_eq!(file_identifier(3, Some(&PyStr::from("AUDIO_TS")), 0x02, 4, 261).unwrap(),
                   audio);
    }

    #[test]
    fn iso_dates() {
        let at = Date::utc(2026, 10, 10, 14, 4, 56);
        assert_eq!(iso_dir_date(&at), [126, 10, 10, 14, 4, 56, 0]);
        assert_eq!(iso_volume_date(&Date::utc(2026, 10, 10, 14, 4, 59)), b"2026101014045900\0");
        let jst = Date { offset: Some(9 * 3600), ..at };
        assert_eq!(iso_dir_date(&jst)[6], 36);
    }

    #[test]
    fn dvd_order() {
        let mut names: Vec<PyStr> = ["VTS_02_0.BUP", "VTS_01_1.VOB", "VIDEO_TS.BUP",
            "VTS_01_0.BUP", "VTS_10_0.IFO", "VTS_01_0.VOB", "VIDEO_TS.VOB", "VTS_01_9.VOB",
            "VTS_02_0.IFO", "VTS_01_0.IFO", "VIDEO_TS.IFO", "JUNK.TXT", "VTS_01_2.VOB"]
            .iter().map(|s| PyStr::from(*s)).collect();
        names.sort_by_key(dvd_sort_key);
        let got: Vec<String> = names.iter().map(|n| n.to_string()).collect();
        assert_eq!(got, ["VIDEO_TS.IFO", "VIDEO_TS.VOB", "VIDEO_TS.BUP", "VTS_01_0.IFO",
                         "VTS_01_0.VOB", "VTS_01_1.VOB", "VTS_01_2.VOB", "VTS_01_9.VOB",
                         "VTS_01_0.BUP", "VTS_02_0.IFO", "VTS_02_0.BUP", "VTS_10_0.IFO",
                         "JUNK.TXT"]);
    }

    #[test]
    fn iso_names() {
        let mut tree = Tree { nodes: Vec::new() };
        let d = tree.add(PyStr::new(), None, true, 0, None);
        let entries = [("README.TXT", false), ("readme.txt", false), ("noext", false),
                       ("Behind the scenes.mpeg", false), ("Café.jpg", false),
                       ("写真.png", false), ("Extras", true), ("a.b.c", false),
                       ("VIDEO_TS", true), ("Long folder name", true)];
        for (name, is_dir) in entries {
            let c = tree.add(PyStr::from(name), None, is_dir, 0, Some(d));
            tree.nodes[d].children.push(c);
        }
        assign_iso_names(&mut tree, d);
        let got: Vec<String> = tree.nodes[d].children.iter()
            .map(|&c| String::from_utf8(iso_ident(&tree.nodes[c])).unwrap()).collect();
        assert_eq!(got, ["README.TXT;1", "README_1.TXT;1", "NOEXT.;1", "BEHIND_T.MPE;1",
                         "CAFE.JPG;1", "_.PNG;1", "EXTRAS", "A_B.C;1", "VIDEO_TS", "LONG_FOL"]);
    }

    #[test]
    fn extents_split_at_max_extent() {
        let ext = extents(MAX_EXTENT * 2 + 5000, 1000, MAX_EXTENT);
        assert_eq!(ext, vec![(MAX_EXTENT as u32, 1000),
                             (MAX_EXTENT as u32, 1000 + (MAX_EXTENT / SECTOR) as u32),
                             (5000, 1000 + 2 * (MAX_EXTENT / SECTOR) as u32)]);
        assert!(extents(0, 7, MAX_EXTENT).is_empty());
    }

    #[test]
    fn records_never_cross_a_sector() {
        let recs: Vec<Vec<u8>> = (0..70).map(|_| vec![1u8; 40]).collect();
        let packed = pack_records(&recs);
        assert_eq!(packed.len(), 2 * SECTOR as usize);
        assert_eq!(packed[51 * 40..SECTOR as usize], vec![0u8; SECTOR as usize - 51 * 40][..]);
    }
}
