<p><img src="docs/images/logo/lockup-dark.svg" alt="udfkit" height="56"></p>

# udfkit

Write **DVD-Video** and **Blu-ray** disc images in pure Python: no external
programs, no root, no dependencies beyond the standard library.

* **DVD-Video** (`udfkit.dvd`): UDF 1.02 + ISO 9660 "bridge", the file
  systems DVD players and libdvdread (VLC, mpv) read. The VIDEO_TS files are
  placed where their IFO files say they start, as `genisoimage -dvd-video
  -udf` does, and the image comes out the same size with the same sector map.
* **Blu-ray** (`udfkit.bluray`): UDF 2.50 with a metadata partition, as
  BD-ROM discs use and libbluray (through libudfread) reads.
* **Volume names** (`udfkit.info`): the ISO 9660 and UDF names of an image.
* **Checksum manifest** (`udfkit.manifest`): the image's SHA-256 and every
  file's SHA-256, written beside the image, and `udfkit verify` reading the
  image back against them.

Images are deterministic: the same files and date give the same bytes.

日本語の説明は [README.ja.md](README.ja.md) にあります。

## Why

Python's ISO library (pycdlib) writes UDF 2.60 only. DVD players expect UDF
1.02, and Blu-ray discs use 2.50. The other ways to make such images are:

* old command-line tools (mkisofs / genisoimage);
* macOS's own `hdiutil`;
* tools that need a mounted file system and root (udftools).

udfkit runs anywhere Python runs.

## Install

```sh
pip install udfkit
```

A release is made by the version: when the version in `pyproject.toml`
(and `udfkit/__init__.py`) reaches `main` without a tag of its own,
`.github/workflows/release.yml` runs the tests, builds the package, makes
the GitHub release with its tag and publishes to PyPI (trusted publishing,
environment `pypi`). Merging the version bump is all it takes.

## Versions

1.0.0 is 0.3.4 with another number: [oncemore](https://github.com/kajisho5/oncemore)
makes its disc images with it, and the Python package and the Rust crate write the
same bytes. It covers what this README describes: the functions, the command
line and `contract/contract.json`. From here on the first number goes up when a
change breaks a caller of these, or when the same input gives other bytes and no
fault was the reason.

## Use

```sh
udfkit dvd    path/to/disc  disc.iso --label MY_DISC   # disc/ holds VIDEO_TS (and AUDIO_TS, extras)
udfkit bluray path/to/bd    bd.iso   --label MY_BD     # bd/ holds BDMV
udfkit verify disc.iso                               # read it back against disc.iso.manifest.json
udfkit info   disc.iso
udfkit contract --json                               # machine-readable contract (AI Video Production OS registry)
```

`contract/contract.json` is that contract committed as a file (the `contract --json` output,
unchanged), so any release's contract is `git show vX.Y.Z:contract/contract.json`, with nothing
installed or run. Regenerate it with `python contract/generate.py` after a contract change or a
version bump; a unit test fails when it is stale.

```python
from udfkit import dvd, bluray

stats = dvd.write_image("disc", "disc.iso", "MY_DISC")
print(stats["bytes"], stats["extents"]["/VIDEO_TS/VTS_01_1.VOB"])   # (first sector, size)

bluray.write_image("bd", "bd.iso", "MY_BD")
```

`dvd.write_image(..., shift=n)` puts `n` empty sectors before VIDEO_TS. It is
used to put a dual-layer disc's layer break on an ECC block (16 sectors).

`dvd.write_image(..., ecc=True)` (`udfkit dvd --ecc`) makes the image a whole
number of ECC blocks, the 16-sector unit a DVD is recorded in: the tail of
anchors after the data grows by 0 to 15 sectors. Without it the image is as
large as genisoimage's, which is usually not a multiple of 16 sectors.

A Blu-ray image is always a whole number of 64 KiB clusters (32 sectors), the
unit a Blu-ray is recorded in, and a clip of over 1 GiB is divided between
two of its aligned units (6144 bytes), never inside one.

### A name in Japanese (or any letters)

The label is A-Z, 0-9 and `_` (ISO 9660). `udf_label=` (`--udf-label`) gives
the name a computer shows in any 1-32 printable characters, Japanese too: it
is written in the UDF logical volume and file set identifiers (as 16-bit
OSTA CS0), which macOS, Windows and Linux show. The ISO 9660 name and the
UDF primary volume name keep the label, because libdvdread (VLC, mpv) takes
a DVD's title from the primary volume and reads only the low byte of a
16-bit character.

```python
dvd.write_image("disc", "disc.iso", "SAKURA_2026", udf_label="さくら幼稚園 発表会")
```

### Checksum manifest and verify

`udfkit dvd` and `udfkit bluray` write two files beside the image
(`--no-manifest` leaves them out):

* `disc.iso.sha256`: the image's SHA-256, as `sha256sum -c disc.iso.sha256`
  (or `shasum -a 256 -c`) reads it. An image name with a newline or a
  backslash is escaped as GNU sha256sum does (the line starts with `\`, the
  name has `\n` and `\\`);
* `disc.iso.manifest.json`: the image's size and SHA-256, and for every file
  its path, first sector, size and SHA-256. The file hashes are read back
  from the image, so they say what the image holds.

`udfkit verify disc.iso` reads the image again and compares. A changed byte
is reported with the file it belongs to; the exit status is 1:

```
udfkit: /work/disc.iso: /VIDEO_TS/VTS_01_1.VOB does not match the manifest
  write the image again from its source folder, or copy it again
```

Damage outside every file (the file system structures) is reported as
such. A sidecar that cannot be written, or a `.sha256` file that is
not UTF-8, ends in a `udfkit:` error that names the file. `--json` prints the whole result; `--manifest PATH` reads a manifest
kept elsewhere. From Python:

```python
from udfkit import dvd, manifest

stats = dvd.write_image("disc", "disc.iso", "MY_DISC")
manifest.write_manifest("disc.iso", stats["extents"])
print(manifest.verify("disc.iso")["bad_files"])     # [] when the image is intact
```

## Tests

```sh
python -m unittest discover -s tests -t .
```

The tests read every structure back with their own reader, independent of
the writer: every descriptor tag, checksum and CRC, and the UDF and ISO 9660
directories. When these tools are installed, the tests also check:

* **isoinfo** lists and extracts the files of a DVD image;
* **libudfread** (the reader libbluray uses) reads every file of a Blu-ray
  image back, and a clip of over 4 GiB at both sides of each of its extents;
* **ffmpeg + dvdauthor + genisoimage**: a real VIDEO_TS gives the same image
  size and sector map as `genisoimage -dvd-video -udf`.

udfkit was first written for [oncemore](https://github.com/kajisho5/oncemore),
a DVD and Blu-ray authoring app. There its images are played back with
libdvdnav and libbluray on every change.

## Rust implementation

`rust/` holds a second implementation of udfkit in Rust (standard library
only, no crates): the same `udfkit` command with the same commands, options,
output, exit codes and contract. It is tested to write the same bytes as the
Python one: `tests/test_rust_parity.py` runs both command lines on the same
inputs and compares every image, manifest and output byte for byte (it is
skipped only when cargo is not installed). A fix to the bytes either one
writes is made in both in the same change, Python first, so the two stay
identical; a fault found in one is fixed, not copied into the other.

```sh
cargo build --release --manifest-path rust/Cargo.toml   # rust/target/release/udfkit
cargo test --manifest-path rust/Cargo.toml
```

To stamp a fixed date instead of the current time, set `UDFKIT_DATE`
(ISO 8601, for example `2026-10-10T14:04:59+00:00`); the Python API takes the
same date as `date=`.

The Python package is still the one released to PyPI and the one oncemore
uses; the Rust implementation is not released yet.

## Support

udfkit is free and stays free. If it saves you time, you can support its
development through [GitHub Sponsors](https://github.com/sponsors/kajisho5)
(the **Sponsor** button at the top of this repository). Bug reports help just
as much: [Issues](https://github.com/kajisho5/udfkit/issues).

The logo, colours and writing rules: [docs/DESIGN.md](docs/DESIGN.md).

## License

Apache License 2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
