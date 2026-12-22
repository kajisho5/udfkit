//! Write a Blu-ray disc image (UDF 2.50 with a metadata partition).
//!
//! The same layout, byte for byte, as the Python `udfkit.bluray` (whose
//! module documentation describes it): the volume structures, the metadata
//! file and mirror Extended File Entries at partition blocks 0 and 1, the
//! metadata file (file set, directories, file entries) from block 32, the
//! file data, the mirror, and the anchor at N-1 (N a whole number of 64 KiB
//! clusters).

use crate::date::Date;
use crate::dvd::{extents, fid_ident, fid_len, file_entry_with, file_identifier_with, icb_tag, Sink};
use crate::error::{strerror, udf, Error, Result, UdfError};
use crate::paths;
use crate::pystr::PyStr;
use crate::udf::*;

pub const UDF_REVISION: u16 = 0x0250;
pub const DESCRIPTOR_VERSION: u16 = 3; // NSR03
pub const PARTITION_CONTENTS_ID: &[u8] = b"+NSR03";
pub const METADATA_PARTITION_ID: &[u8] = b"*UDF Metadata Partition";
pub const TAG_EXTENDED_FILE_ENTRY: u16 = 266;
pub const FILE_TYPE_METADATA: u8 = 250;
pub const FILE_TYPE_METADATA_MIRROR: u8 = 251;
pub const AD_SHORT: u16 = 0;
pub const AD_LONG: u16 = 1;

pub const VRS_SECTOR: u64 = 16;
pub const MAIN_VDS_SECTOR: u32 = 32;
pub const RESERVE_VDS_SECTOR: u32 = 48;
pub const VDS_SECTORS: u32 = 16;
pub const LVIS_SECTOR: u32 = 64;
pub const LVIS_SECTORS: u32 = 2;
pub const ANCHOR_SECTOR: u32 = 256;
pub const PARTITION_START: u64 = 257;
pub const META_UNIT: u64 = 32; // allocation and alignment unit of the metadata file
pub const META_START: u64 = 32; // partition block where the metadata file begins
pub const PHYSICAL: u16 = 0;
pub const METADATA: u16 = 1;
pub const BLOCK_SECTORS: u64 = 32; // what a drive writes at a time (a 64 KiB cluster)
/// < 2^30, a whole number of clusters and of a stream file's aligned units
/// (6144 bytes: 32 source packets of 192), so no unit is cut in two where a
/// clip of over 1 GiB goes on in its next extent.
pub const MAX_EXTENT: u64 = 0x3FFF_0000;

fn tag(buf: Vec<u8>, tag_id: u16, location: u32) -> Vec<u8> {
    tagged(buf, tag_id, DESCRIPTOR_VERSION, location)
}

fn align(n: u64, unit: u64) -> u64 {
    n.div_ceil(unit) * unit
}

// ==============================================================================
// volume structures
// ==============================================================================

pub fn anchor_pointer(location: u32) -> Vec<u8> {
    let mut buf = vec![0u8; 512];
    put_u32(&mut buf, 16, VDS_SECTORS * SECTOR as u32);
    put_u32(&mut buf, 20, MAIN_VDS_SECTOR);
    put_u32(&mut buf, 24, VDS_SECTORS * SECTOR as u32);
    put_u32(&mut buf, 28, RESERVE_VDS_SECTOR);
    tag(buf, TAG_ANCHOR_POINTER, location)
}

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

pub fn implementation_use_volume(location: u32, label: &PyStr) -> Vec<u8> {
    let mut buf = vec![0u8; 512];
    put_u32(&mut buf, 16, 1);
    put(&mut buf, 20, &entity_id(LV_INFO_ID, &UDF_REVISION.to_le_bytes(), 0));
    put(&mut buf, 52, &charspec());
    put(&mut buf, 116, &dstring(label, 128));
    put(&mut buf, 352, &impl_id());
    tag(buf, TAG_IMPLEMENTATION_USE, location)
}

pub fn partition(location: u32, start: u32, length: u32) -> Vec<u8> {
    let mut buf = vec![0u8; 512];
    put_u32(&mut buf, 16, 2);
    put_u16(&mut buf, 20, PARTITION_FLAG_ALLOCATED);
    put(&mut buf, 24, &entity_id(PARTITION_CONTENTS_ID, b"", 0));
    put_u32(&mut buf, 184, ACCESS_READ_ONLY);
    put_u32(&mut buf, 188, start);
    put_u32(&mut buf, 192, length);
    put(&mut buf, 196, &impl_id());
    tag(buf, TAG_PARTITION, location)
}

/// UDF 2.50 2.2.10 Metadata Partition Map (a type 2 map, 64 bytes).
pub fn metadata_partition_map(meta_block: u32, mirror_block: u32) -> Vec<u8> {
    let mut m = vec![0u8; 64];
    m[0] = 2;
    m[1] = 64;
    put(&mut m, 4, &entity_id(METADATA_PARTITION_ID, &UDF_REVISION.to_le_bytes(), 0));
    put_u16(&mut m, 36, 1);
    put_u16(&mut m, 38, 0);
    put_u32(&mut m, 40, meta_block);
    put_u32(&mut m, 44, mirror_block);
    put_u32(&mut m, 48, 0xFFFF_FFFF); // no bitmap
    put_u32(&mut m, 52, META_UNIT as u32);
    put_u16(&mut m, 56, META_UNIT as u16);
    m[58] = 1; // the mirror duplicates
    m
}

pub fn logical_volume(location: u32, label: &PyStr, meta_block: u32, mirror_block: u32) -> Vec<u8> {
    let mut maps = vec![1u8, 6, 1, 0, 0, 0];
    maps.extend(metadata_partition_map(meta_block, mirror_block));
    let mut buf = vec![0u8; 440 + maps.len()];
    put_u32(&mut buf, 16, 3);
    put(&mut buf, 20, &charspec());
    put(&mut buf, 84, &dstring(label, 128));
    put_u32(&mut buf, 212, SECTOR as u32);
    put(&mut buf, 216, &domain_id(UDF_REVISION));
    // the File Set Descriptor: metadata partition, block 0
    put_u32(&mut buf, 248, 2 * SECTOR as u32);
    put_u32(&mut buf, 252, 0);
    put_u16(&mut buf, 256, METADATA);
    put_u32(&mut buf, 264, maps.len() as u32);
    put_u32(&mut buf, 268, 2);
    put(&mut buf, 272, &impl_id());
    put_u32(&mut buf, 432, LVIS_SECTORS * SECTOR as u32);
    put_u32(&mut buf, 436, LVIS_SECTOR);
    put(&mut buf, 440, &maps);
    tag(buf, TAG_LOGICAL_VOLUME, location)
}

pub fn unallocated_space(location: u32) -> Vec<u8> {
    let mut buf = vec![0u8; 24];
    put_u32(&mut buf, 16, 4);
    tag(buf, TAG_UNALLOCATED_SPACE, location)
}

pub fn terminating(location: u32) -> Vec<u8> {
    tag(vec![0u8; 512], TAG_TERMINATING, location)
}

/// Closed LVID; `sizes` is the size of each partition (physical, metadata).
pub fn logical_volume_integrity(location: u32, date: &Date, next_unique_id: u64, sizes: &[u32],
                                files: u32, directories: u32) -> Vec<u8> {
    let n = sizes.len();
    let mut buf = vec![0u8; 80 + 8 * n + 46];
    put(&mut buf, 16, &udf_timestamp(date));
    put_u32(&mut buf, 28, INTEGRITY_CLOSE);
    put_u64(&mut buf, 40, next_unique_id);
    put_u32(&mut buf, 72, n as u32);
    put_u32(&mut buf, 76, 46);
    for (i, &size) in sizes.iter().enumerate() {
        // ECMA-167 3/10.10.8-9: free space table (none), then size table.
        put_u32(&mut buf, 80 + 4 * i, 0);
        put_u32(&mut buf, 80 + 4 * n + 4 * i, size);
    }
    let imp = 80 + 8 * n;
    put(&mut buf, imp, &impl_id());
    put_u32(&mut buf, imp + 32, files);
    put_u32(&mut buf, imp + 36, directories);
    for i in 0..3 {
        put_u16(&mut buf, imp + 40 + 2 * i, UDF_REVISION);
    }
    tag(buf, TAG_LOGICAL_VOLUME_INTEGRITY, location)
}

// ==============================================================================
// file structures
// ==============================================================================

pub fn file_set(label: &PyStr, root_block: u32, date: &Date) -> Vec<u8> {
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
    put_u16(&mut buf, 408, METADATA);
    put(&mut buf, 416, &domain_id(UDF_REVISION));
    tag(buf, TAG_FILE_SET, 0)
}

pub fn file_identifier(block: u32, name: Option<&PyStr>, characteristics: u8, icb_block: u32,
                       unique_id: u64) -> Result<Vec<u8>> {
    let ident = fid_ident(name, false)?;
    Ok(file_identifier_with(block, &ident, characteristics, icb_block, METADATA, unique_id,
                            DESCRIPTOR_VERSION))
}

/// File Entry in the metadata partition: a directory's identifiers are in
/// the metadata partition (short_ad); a file's data is in the physical
/// partition (long_ad).
pub fn file_entry(block: u32, is_dir: bool, size: u64, data_block: u64, unique_id: u64,
                  link_count: u16, date: &Date) -> Result<Vec<u8>> {
    let mut ads = Vec::new();
    for (n, b) in extents(size, data_block, MAX_EXTENT) {
        ads.extend_from_slice(&n.to_le_bytes());
        ads.extend_from_slice(&b.to_le_bytes());
        if !is_dir {
            ads.extend_from_slice(&PHYSICAL.to_le_bytes());
            ads.extend_from_slice(&[0u8; 6]);
        }
    }
    file_entry_with(block, is_dir, size, &ads, if is_dir { AD_SHORT } else { AD_LONG }, unique_id,
                    link_count, date, DESCRIPTOR_VERSION)
}

/// ECMA-167 4/14.17 Extended File Entry of the metadata file or its
/// mirror: one short_ad extent in the physical partition.
pub fn metadata_file_entry(block: u32, file_type: u8, start: u32, blocks: u32, date: &Date)
                           -> Vec<u8> {
    let mut buf = vec![0u8; 216 + 8];
    icb_tag(&mut buf, file_type, AD_SHORT);
    put_u32(&mut buf, 36, UID_NONE);
    put_u32(&mut buf, 40, UID_NONE);
    put_u32(&mut buf, 44, 0);
    put_u16(&mut buf, 48, 1);
    let bytes = blocks as u64 * SECTOR;
    put_u64(&mut buf, 56, bytes);
    put_u64(&mut buf, 64, bytes);
    put_u64(&mut buf, 72, blocks as u64);
    let stamp = udf_timestamp(date);
    for off in [80, 92, 104, 116] {
        put(&mut buf, off, &stamp);
    }
    put_u32(&mut buf, 128, 1);
    put(&mut buf, 168, &impl_id());
    put_u64(&mut buf, 200, 0);
    put_u32(&mut buf, 208, 0);
    put_u32(&mut buf, 212, 8);
    put_u32(&mut buf, 216, bytes as u32);
    put_u32(&mut buf, 220, start);
    tag(buf, TAG_EXTENDED_FILE_ENTRY, block)
}

// ==============================================================================
// the tree
// ==============================================================================

#[derive(Default)]
struct Node {
    name: PyStr,
    src: Vec<u8>,
    is_dir: bool,
    size: u64,
    children: Vec<usize>,
    parent: Option<usize>,
    fe_block: u64,
    dir_bytes: u64,
    unique_id: u64,
    block: u64,
}

struct Tree {
    nodes: Vec<Node>,
}

impl Tree {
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

    fn walk(&self) -> Vec<usize> {
        let mut out = Vec::new();
        let mut stack = vec![0];
        while let Some(n) = stack.pop() {
            out.push(n);
            stack.extend(self.nodes[n].children.iter().rev());
        }
        out
    }
}

/// Everything under src_dir except hidden entries, by name.
fn scan_tree(src_dir: &[u8], skip: Option<&[u8]>) -> Result<Tree> {
    let mut tree = Tree { nodes: vec![Node { src: src_dir.to_vec(), is_dir: true, ..Default::default() }] };
    fn scan(tree: &mut Tree, node: usize, path: &[u8], skip: Option<&[u8]>) -> Result<()> {
        let entries = paths::scandir_sorted(path).map_err(|e| {
            Error::Udf(UdfError::new(format!("cannot read {}: {}", PyStr::from_bytes(path),
                                             strerror(&e))))
        })?;
        for e in entries {
            if e.name.starts_with_char('.') || skip.is_some_and(|s| paths::realpath(&e.path) == s) {
                continue;
            }
            let child = if e.is_dir {
                tree.nodes.push(Node { name: e.name.clone(), src: e.path.clone(), is_dir: true,
                                       parent: Some(node), ..Default::default() });
                let c = tree.nodes.len() - 1;
                scan(tree, c, &e.path, skip)?;
                c
            } else if e.is_file {
                tree.nodes.push(Node { name: e.name.clone(), src: e.path.clone(), size: e.size,
                                       parent: Some(node), ..Default::default() });
                tree.nodes.len() - 1
            } else {
                continue;
            };
            tree.nodes[node].children.push(child);
        }
        Ok(())
    }
    scan(&mut tree, 0, src_dir, skip)?;
    Ok(tree)
}

// ==============================================================================
// writing
// ==============================================================================

/// Options of [`write_image`] beyond the source, output and label.
#[derive(Default)]
pub struct Options<'a> {
    /// The date every structure is stamped with; `None` is now (UTC).
    pub date: Option<Date>,
    /// Called with the fraction written, from 0.0 to 1.0.
    pub on_progress: Option<&'a mut dyn FnMut(f64)>,
    /// The UDF volume name in place of the label.
    pub udf_label: Option<PyStr>,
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
    pub udf_revision: &'static str,
    /// (path, first sector, bytes) of every file, in tree order.
    pub extents: Vec<(PyStr, u64, u64)>,
}

struct Plan {
    dirs: Vec<usize>,
    files: Vec<usize>,
    meta_blocks: u64,
    mirror: u64,
    data_end: u64,
    partition_length: u64,
    total: u64,
    next_unique_id: u64,
}

/// Write a UDF 2.50 image of `src_dir` (a BDMV disc folder) to `out_path`.
/// See the Python `udfkit.bluray.write_image`.
pub fn write_image(src_dir: &[u8], out_path: &[u8], label: &PyStr, opts: Options) -> Result<Stats> {
    let label = validate_label(label)?;
    let udf_name = match &opts.udf_label {
        None => PyStr::from(label.as_str()),
        Some(u) => validate_udf_label(u)?,
    };
    let date = opts.date.unwrap_or_else(Date::now_utc);
    let out_path = paths::abspath(out_path);
    let skip = paths::realpath(&out_path);
    let mut tree = scan_tree(src_dir, Some(&skip))?;
    if !tree.nodes[0].children.iter().any(|&c| tree.nodes[c].name.eq_str("BDMV") && tree.nodes[c].is_dir) {
        return udf(format!("{} has no BDMV directory", PyStr::from_bytes(src_dir)));
    }
    let plan = plan(&mut tree)?;
    let mut on_progress = opts.on_progress;
    if let Err(e) = write(&tree, &plan, &out_path, &label, &date, &mut on_progress, &udf_name) {
        let _ = std::fs::remove_file(paths::os(&out_path));
        return Err(e);
    }
    Ok(Stats {
        path: PyStr::from_bytes(&out_path),
        sectors: plan.total,
        bytes: plan.total * SECTOR,
        files: plan.files.len(),
        directories: plan.dirs.len(),
        label,
        udf_revision: "2.50",
        extents: plan.files.iter()
            .map(|&n| (tree.path(n), PARTITION_START + tree.nodes[n].block, tree.nodes[n].size))
            .collect(),
    })
}

fn plan(tree: &mut Tree) -> Result<Plan> {
    let all = tree.walk();
    let dirs: Vec<usize> = all.iter().copied().filter(|&n| tree.nodes[n].is_dir).collect();
    let files: Vec<usize> = all.iter().copied().filter(|&n| !tree.nodes[n].is_dir).collect();
    let (mut block, mut uid) = (2u64, FIRST_UNIQUE_ID);
    for &d in &dirs {
        if d == 0 {
            tree.nodes[d].unique_id = 0;
        } else {
            tree.nodes[d].unique_id = uid;
            uid += 1;
        }
        let mut bytes = fid_len(&[]);
        for &c in &tree.nodes[d].children {
            bytes += fid_len(&fid_ident(Some(&tree.nodes[c].name), false)?);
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
    let meta_blocks = align(block, META_UNIT);
    let mut pos = META_START + meta_blocks;
    for &f in &files {
        let size = tree.nodes[f].size;
        tree.nodes[f].block = if size > 0 { pos } else { 0 };
        pos += sectors(size);
    }
    let mirror = align(pos, META_UNIT);
    // (whole clusters, so that a drive pads nothing after the last anchor and
    // it stays the disc's last sector)
    let total = align(PARTITION_START + mirror + meta_blocks + 1, BLOCK_SECTORS);
    Ok(Plan { dirs, files, meta_blocks, mirror, data_end: pos,
              partition_length: total - 1 - PARTITION_START, total, next_unique_id: uid })
}

/// The metadata file's blocks.
fn metadata(tree: &Tree, plan: &Plan, label: &PyStr, date: &Date) -> Result<Vec<u8>> {
    let mut meta = vec![0u8; (plan.meta_blocks * SECTOR) as usize];
    let mut putm = |block: u64, data: &[u8]| {
        let off = (block * SECTOR) as usize;
        if meta.len() < off + data.len() {
            meta.resize(off + data.len(), 0);
        }
        meta[off..off + data.len()].copy_from_slice(data);
    };
    putm(0, &file_set(label, tree.nodes[0].fe_block as u32, date));
    putm(1, &terminating(1));
    for &d in &plan.dirs {
        let n = &tree.nodes[d];
        let links = 1 + n.children.iter().filter(|&&c| tree.nodes[c].is_dir).count() as u16;
        let first = n.fe_block + 1;
        putm(n.fe_block, &file_entry(n.fe_block as u32, true, n.dir_bytes, first, n.unique_id,
                                     links, date)?);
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
        putm(first, &fids);
    }
    for &f in &plan.files {
        let n = &tree.nodes[f];
        putm(n.fe_block, &file_entry(n.fe_block as u32, false, n.size, n.block, n.unique_id, 1,
                                     date)?);
    }
    Ok(meta)
}

#[allow(clippy::too_many_arguments)]
fn write(tree: &Tree, plan: &Plan, out_path: &[u8], label: &str, date: &Date,
         on_progress: &mut Option<&mut dyn FnMut(f64)>, udf_name: &PyStr) -> Result<()> {
    let p_start = PARTITION_START;
    let p_len = plan.partition_length as u32;
    let mut head = vec![0u8; ((p_start + META_START) * SECTOR) as usize];
    let mut puth = |sector: u64, data: &[u8]| {
        let off = (sector * SECTOR) as usize;
        head[off..off + data.len()].copy_from_slice(data);
    };
    for (i, ident) in [b"BEA01", b"NSR03", b"TEA01"].iter().enumerate() {
        puth(VRS_SECTOR + i as u64, &volume_recognition(*ident));
    }
    let label_s = PyStr::from(label);
    let vset = volume_set(date, label);
    for base in [MAIN_VDS_SECTOR, RESERVE_VDS_SECTOR] {
        let b = base as u64;
        puth(b, &primary_volume(base, &label_s, &vset, date));
        puth(b + 1, &implementation_use_volume(base + 1, udf_name));
        puth(b + 2, &partition(base + 2, p_start as u32, p_len));
        puth(b + 3, &logical_volume(base + 3, udf_name, 0, 1));
        puth(b + 4, &unallocated_space(base + 4));
        puth(b + 5, &terminating(base + 5));
    }
    puth(LVIS_SECTOR as u64, &logical_volume_integrity(
        LVIS_SECTOR, date, plan.next_unique_id, &[p_len, plan.meta_blocks as u32],
        plan.files.len() as u32, plan.dirs.len() as u32));
    puth(LVIS_SECTOR as u64 + 1, &terminating(LVIS_SECTOR + 1));
    puth(ANCHOR_SECTOR as u64, &anchor_pointer(ANCHOR_SECTOR));
    puth(p_start, &metadata_file_entry(0, FILE_TYPE_METADATA, META_START as u32,
                                       plan.meta_blocks as u32, date));
    puth(p_start + 1, &metadata_file_entry(1, FILE_TYPE_METADATA_MIRROR, plan.mirror as u32,
                                           plan.meta_blocks as u32, date));
    let meta = metadata(tree, plan, udf_name, date)?;

    let total_bytes = plan.total * SECTOR;
    let mut sink = Sink::create(out_path, total_bytes, on_progress)?;
    sink.write(&head)?;
    sink.write(&meta)?;
    sink.progress((head.len() + meta.len()) as u64);
    let pad = [0u8; SECTOR as usize];
    for &f in &plan.files {
        let n = &tree.nodes[f];
        if n.size == 0 {
            continue;
        }
        sink.copy_file(&n.src, n.size)?;
        let p = ((SECTOR - n.size % SECTOR) % SECTOR) as usize;
        sink.write(&pad[..p])?;
        sink.progress(p as u64);
    }
    let gap = (plan.mirror - plan.data_end) * SECTOR;
    sink.zeros(gap)?;
    sink.write(&meta)?;
    let room = plan.partition_length - plan.mirror - plan.meta_blocks;
    sink.zeros(room * SECTOR)?;
    let mut anchor = anchor_pointer((plan.total - 1) as u32);
    anchor.resize(SECTOR as usize, 0);
    sink.write(&anchor)?;
    sink.progress(gap + meta.len() as u64 + (room + 1) * SECTOR);
    sink.check(total_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_files_use_several_extents() {
        let date = Date::utc(2026, 10, 10, 12, 0, 0);
        let size = MAX_EXTENT * 2 + 5000;
        let fe = file_entry(10, false, size, 1000, 20, 1, &date).unwrap();
        assert_eq!(u32::from_le_bytes(fe[172..176].try_into().unwrap()), 3 * 16);
        for (i, (n, b)) in [(MAX_EXTENT, 1000), (MAX_EXTENT, 1000 + MAX_EXTENT / SECTOR),
                            (5000, 1000 + 2 * MAX_EXTENT / SECTOR)].iter().enumerate() {
            let at = 176 + 16 * i;
            assert_eq!(u32::from_le_bytes(fe[at..at + 4].try_into().unwrap()) as u64, *n);
            assert_eq!(u32::from_le_bytes(fe[at + 4..at + 8].try_into().unwrap()) as u64, *b);
            assert_eq!(&fe[at + 8..at + 16], &[0u8; 8]);
        }
        assert_eq!(crc_itu_t(&fe[16..]), u16::from_le_bytes([fe[8], fe[9]]));
        assert_eq!(tag_checksum(&fe), fe[4]);
    }

    #[test]
    fn metadata_map_and_lvd() {
        let lvd = logical_volume(35, &PyStr::from("MY_BD"), 0, 1);
        assert_eq!(lvd.len(), 510);
        assert_eq!(&lvd[217..236], b"*OSTA UDF Compliant");
        assert_eq!(u16::from_le_bytes([lvd[240], lvd[241]]), 0x0250);
        assert_eq!(&lvd[264..272], &[70, 0, 0, 0, 2, 0, 0, 0]);
        assert_eq!(&lvd[446..448], b"\x02\x40");
        assert_eq!(&lvd[451..474], b"*UDF Metadata Partition");
    }
}
