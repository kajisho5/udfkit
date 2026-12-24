# Changelog

Releases before 0.3.1 are described in their GitHub releases.

## 1.0.0

* 0.3.4 with another number. What 1.x keeps is in the README, "Versions".
* `contract/contract.json` calls what udfkit provides `STABLE`.

## 0.3.4

* Blu-ray (UDF 2.50): a file of over 1 GiB is recorded in extents of
  0x3FFF0000 bytes (2^30 - 65536), where they were 2^30 - 2048. A clip on a
  Blu-ray is made of aligned units of 6144 bytes (32 source packets), and
  2^30 - 2048 is not a multiple of that: the unit at the end of each extent
  was cut in two. The file's data lies where it did, without a gap; only the
  allocation descriptors differ. A DVD image keeps its extents (a title VOB
  is at most one of them long).
* Blu-ray: the image is a whole number of 64 KiB clusters, what a drive
  writes at a time. The last anchor was at the image's last sector and the
  drive filled the cluster after it, so it was not at the disc's last sector.
* Tested: a clip of 4.12 GiB in an image, read back with libudfread at both
  sides of each extent and of 4 GiB.

## 0.3.3

* Checksum sidecars (udfkit#17). `write_manifest` reports an OSError while
  creating, writing or closing `IMAGE.sha256` or `IMAGE.manifest.json` as a
  `UdfError` that names the sidecar (`cannot write PATH: REASON`), where it
  used to end the command line in a traceback.
* `IMAGE.sha256`: an image name with a newline or a backslash is written as
  GNU sha256sum writes it: the record starts with `\`, and the name has
  `\n` for a newline and `\\` for a backslash. Other names are written as
  before. `verify` reads both forms (`manifest.read_sum_record`).
* `verify`: a `.sha256` file that is not UTF-8 is a `UdfError` (`cannot
  read PATH: 'utf-8' codec can't decode ...`), not a traceback.
* The contract-diff workflow also runs on the `edited` pull request event,
  so a pull request moved to another base branch is compared again.
* The Rust implementation does the same, with parity cases for each.

## 0.3.2

* `rust/`: a Rust implementation of udfkit (standard library only), with the
  same command line, tested to write the same bytes as the Python one
  (`tests/test_rust_parity.py`). Not part of the Python package.

* Blu-ray (UDF 2.50): the Logical Volume Integrity Descriptor's Size Table
  now gives the size of both partitions. The free-space loop packed two
  Uint32 per partition, so the second write cleared the Size Table's first
  entry and the physical partition's size was recorded as 0. Per ECMA-167
  3/10.10.8-9 the descriptor holds, after Number of Partitions (2) at BP 72,
  one Free Space Table Uint32 per partition from BP 80 (0, 0: no free
  space) and then one Size Table Uint32 per partition from BP 88 (the
  physical partition's length, then the metadata partition's blocks). Only
  sector 64 changes: bytes 88-91 and the tag's checksum and CRC. The Rust
  implementation, which had copied the fault to keep the same bytes, is
  fixed alongside, so the two still match.

## 0.3.1

* `dvd.write_image(..., ecc=True)` and `udfkit dvd --ecc`: the image is a
  whole number of ECC blocks (its sectors a multiple of 16), the unit a DVD
  is recorded in. The tail of anchor sectors after the data grows by 0 to
  15 sectors; the last anchor stays at N-1 and nothing before the tail
  moves. `dvd.plan_image(src, ecc=True)` gives the same total. Without
  `ecc` the image is as before, as large as genisoimage's.
