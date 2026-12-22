"""The Rust implementation (rust/) against the Python package: the same
command lines, run with both, give the same bytes.

The Rust binary is built with `cargo build --release`; the tests are skipped
only when cargo is not installed (CI installs it, so there they run). Each
case runs the Python command line and then the Rust one on the same input
and output paths with the same fixed date, and compares byte for byte: the
exit status, stdout, stderr, and every file written (the image, IMAGE.sha256,
IMAGE.manifest.json). The Python command line has no date option, so it is
given the date by wrapping its writers (`date=`); the Rust one reads it from
UDFKIT_DATE.

Where Python ends in a traceback (an error it does not catch, such as an
output folder that does not exist), the Rust command line prints only the
traceback's last line: there the last lines of stderr are compared.

The images the Rust binary writes are also read back with the independent
readers of the other tests (UDF and ISO 9660 in test_dvd, isoinfo and
libudfread when installed).
"""

import datetime
import filecmp
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from . import udfread_sim
from .test_dvd import _write, fake_video_ts, have, ifo_video_ts, read_iso, read_udf

ROOT = Path(__file__).resolve().parent.parent
CARGO = shutil.which("cargo")
BINARY = ROOT / "rust" / "target" / "release" / ("udfkit.exe" if os.name == "nt" else "udfkit")
DATE = "2026-10-10T14:04:59+00:00"
SECTOR = 2048
MAX_EXTENT = 0x3FFFF800             # a DVD image's (udfkit.dvd)
BD_EXTENT = 0x3FFF0000              # a Blu-ray image's (udfkit.bluray)

# The Python command line, its writers given UDFKIT_DATE when it is set.
WRAPPER = """
import datetime, functools, os, sys
sys.path.insert(0, os.environ["UDFKIT_ROOT"])
from udfkit import bluray, dvd
date = os.environ.get("UDFKIT_DATE")
if date:
    date = datetime.datetime.fromisoformat(date)
    dvd.write_image = functools.partial(dvd.write_image, date=date)
    bluray.write_image = functools.partial(bluray.write_image, date=date)
from udfkit.__main__ import main
sys.exit(main())
"""

_built = []


def build():
    if not _built:
        r = subprocess.run([CARGO, "build", "--release", "--manifest-path",
                            str(ROOT / "rust" / "Cargo.toml")], capture_output=True, text=True)
        if r.returncode != 0:
            raise AssertionError("cargo build failed:\n" + r.stdout + r.stderr)
        _built.append(True)


def sparse(path, size, marks=()):
    """A file of `size` bytes, zeros except a few patterned blocks at `marks`."""
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as f:
        f.truncate(size)
        for at in marks:
            f.seek(at)
            f.write(bytes((at // 7 + i * 31) & 0xFF for i in range(min(65536, size - at))))


@unittest.skipUnless(CARGO, "cargo is not installed")
class ParityCase(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        build()

    def setUp(self):
        self.tmp = os.path.realpath(tempfile.mkdtemp(prefix="udfkit-parity-"))
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.keep = os.path.join(self.tmp, "_kept")
        os.makedirs(self.keep)
        self.n = 0

    def path(self, *parts):
        return os.path.join(self.tmp, *parts)

    def env(self, date):
        env = {k: v for k, v in os.environ.items() if k not in ("COLUMNS", "LINES")}
        env.update(PYTHONIOENCODING="utf-8", UDFKIT_ROOT=str(ROOT))
        env.pop("UDFKIT_DATE", None)
        if date:
            env["UDFKIT_DATE"] = date
        return env

    def run_impl(self, impl, args, date=DATE, cwd=None):
        cmd = ([sys.executable, "-c", WRAPPER] if impl == "py" else [str(BINARY)]) + list(args)
        r = subprocess.run(cmd, capture_output=True, env=self.env(date), cwd=cwd or self.tmp)
        return r.returncode, r.stdout, r.stderr

    def same(self, args, outputs=(), prepare=None, date=DATE, cwd=None, traceback=False):
        """Run `args` with Python, then with Rust; compare status, stdout,
        stderr (its last line when Python ends in a traceback) and each of
        `outputs` (absent in both, or the same bytes). Returns Python's
        (status, stdout, stderr)."""
        seen = {}
        for impl in ("py", "rs"):
            if prepare:
                prepare()
            rc, out, err = self.run_impl(impl, args, date, cwd)
            files = {}
            for p in outputs:
                if os.path.exists(p):
                    self.n += 1
                    files[p] = os.path.join(self.keep, f"{self.n}-{impl}")
                    shutil.move(p, files[p])
                else:
                    files[p] = None
            seen[impl] = (rc, out, err, files)
        (prc, pout, perr, pfiles), (rrc, rout, rerr, rfiles) = seen["py"], seen["rs"]
        what = f"udfkit {' '.join(map(str, args))}"
        self.assertEqual(rrc, prc, f"{what}: exit status\npython: {perr!r}\nrust: {rerr!r}")
        self.assertEqual(rout, pout, f"{what}: stdout")
        if traceback:
            self.assertIn(b"Traceback", perr, f"{what}: python stderr")
            self.assertEqual(rerr.splitlines()[-1:], perr.splitlines()[-1:], f"{what}: stderr")
        else:
            # (some 3.12 releases' argparse leaves the quotes out of
            # "choose from 'dvd', 'bluray', ..."; 3.11 and 3.13 keep them,
            # as the Rust binary does, so put them back before comparing)
            unquoted = b"(choose from dvd, bluray, verify, info, contract)"
            quoted = b"(choose from 'dvd', 'bluray', 'verify', 'info', 'contract')"
            self.assertEqual(rerr, perr.replace(unquoted, quoted), f"{what}: stderr")
        for p in outputs:
            a, b = pfiles[p], rfiles[p]
            self.assertEqual(a is None, b is None, f"{what}: {p} written by one only")
            if a:
                self.assertEqual(os.path.getsize(a), os.path.getsize(b), f"{what}: size of {p}")
                self.assertTrue(filecmp.cmp(a, b, shallow=False), f"{what}: bytes of {p}")
        self.rust_files = {p: f for p, f in rfiles.items() if f}
        for f in list(pfiles.values()):
            if f:
                os.remove(f)
        return prc, pout, perr

    def image_outputs(self, image):
        return (image, image + ".sha256", image + ".manifest.json")

    def write_both(self, kind, src, image, *extra, **kw):
        """`udfkit kind src image --label ...` with both; the same files."""
        args = [kind, src, image] + list(extra)
        return self.same(args, self.image_outputs(image), **kw)

    def rust_image(self, image):
        """The bytes of the image the Rust binary wrote in the last `same`."""
        with open(self.rust_files[image], "rb") as f:
            return f.read()


class TestDvdParity(ParityCase):
    def test_fake_video_ts(self):
        src, img = self.path("disc"), self.path("d.iso")
        fake_video_ts(src)
        rc, out, _ = self.write_both("dvd", src, img, "--label", "MY_DISC")
        self.assertEqual(rc, 0)
        self.assertIn(b"manifest.json: written", out)
        data = self.rust_image(img)
        files, dirs, _ = read_udf(self, data)
        read_iso(self, data)
        self.assertEqual(dirs, {"/", "/VIDEO_TS", "/AUDIO_TS"})
        self.write_both("dvd", src, img, "--label", "MY_DISC", "--ecc")
        self.assertEqual(len(self.rust_image(img)) % (16 * SECTOR), 0)
        self.write_both("dvd", src, img, "--label", "MY_DISC", "--no-manifest", "--ecc")
        self.write_both("dvd", src, img, "--no-manifest", "--label=MY_DISC")

    def test_several_sizes(self):
        # VIDEO_TS of several sizes: one sector per file, a few MB, files
        # that end inside a sector, three title sets
        sizes = [{"VIDEO_TS.IFO": 1},
                 {"VIDEO_TS.IFO": 2, "VIDEO_TS.VOB": 7, "VIDEO_TS.BUP": 2, "VTS_01_0.IFO": 1,
                  "VTS_01_1.VOB": 1500, "VTS_01_2.VOB": 900, "VTS_01_0.BUP": 1,
                  "VTS_02_0.IFO": 1, "VTS_02_0.VOB": 30, "VTS_02_1.VOB": 2500,
                  "VTS_02_0.BUP": 1, "VTS_03_0.IFO": 1, "VTS_03_1.VOB": 4000, "VTS_03_0.BUP": 1}]
        for i, s in enumerate(sizes):
            src, img = self.path(f"disc{i}"), self.path(f"d{i}.iso")
            fake_video_ts(src, s)
            self.write_both("dvd", src, img, "--label", f"SIZE_{i}")
            read_udf(self, self.rust_image(img))
        src, img = self.path("odd"), self.path("odd.iso")
        for name, n in (("VIDEO_TS.IFO", 1000), ("VTS_01_0.IFO", 5000), ("VTS_01_1.VOB", 70001),
                        ("VTS_01_0.BUP", 2049)):
            _write(os.path.join(src, "VIDEO_TS", name), bytes(range(256)) * (n // 256)
                   + bytes(n % 256))
        self.write_both("dvd", src, img, "--label", "ODD_SIZES", "--ecc")

    def test_ifo_layout(self):
        src, img = self.path("disc"), self.path("d.iso")
        ifo_video_ts(src)
        self.write_both("dvd", src, img, "--label", "IFO_LAYOUT")
        data = self.rust_image(img)
        files, _, _ = read_udf(self, data)
        iso_files, _ = read_iso(self, data)
        for k, v in files.items():
            self.assertEqual(iso_files[k + ";1"], v)

    def test_dvd_rom_content(self):
        src, img = self.path("disc"), self.path("d.iso")
        fake_video_ts(src, {"VIDEO_TS.IFO": 1, "VIDEO_TS.BUP": 1})
        os.makedirs(os.path.join(src, "AUDIO_TS"))
        content = {
            "README.TXT": b"fictional readme\n",
            "Read me.txt": b"first\n",
            "read-me.txt": b"second\n",
            "readme.": b"no extension, a dot",
            "Extras/Behind the scenes (long name).mpeg": b"x" * 5000,
            "Extras/photos/Café Ünïcode.jpg": b"j" * 3000,
            "Extras/photos/写真ギャラリー.png": b"p" * 100,
            "Extras/photos/\U0001F3B5 music.txt": b"astral",
            "Extras/\ufb01le \u2460 \u338f.txt": b"ligature, circled one, kg",
            "Extras/empty.dat": b"",
            "Extras/a/b/c/d/e/f/deep.txt": b"seven levels down\n",
            "Extras/.DS_Store": b"left out",
            "big.bin": bytes(range(256)) * 300,
            ".hidden": b"left out",
            "zz/x.y.z": b"dots",
            "ZZ_ZZ_ZZ_ZZ/same base 1.txt": b"1",
            "ZZ_ZZ_ZZ_ZZ/same base 2.txt": b"2",
            "ZZ_ZZ_ZZ_ZZ/same base 3.txt": b"3",
        }
        for rel, data in content.items():
            _write(os.path.join(src, rel), data)
        os.makedirs(os.path.join(src, "Empty Folder"))
        os.makedirs(os.path.join(src, "zz", "SUB"))
        os.symlink(os.path.join(src, "big.bin"), os.path.join(src, "link to big.bin"))
        os.symlink(os.path.join(src, "nowhere"), os.path.join(src, "broken link"))
        self.write_both("dvd", src, img, "--label", "ROM_CONTENT")
        data = self.rust_image(img)
        files, dirs, _ = read_udf(self, data)
        iso_files, iso_dirs = read_iso(self, data)
        self.assertEqual((len(files), len(dirs)), (len(iso_files), len(iso_dirs)))
        self.assertIn("/Extras/a/b/c/d/e/f", dirs)
        # a name that is not UTF-8 (where the file system allows one)
        try:
            with open(os.path.join(os.fsencode(src), b"latin1 \xe9t\xe9.txt"), "wb") as f:
                f.write(b"bytes")
        except OSError:
            pass
        self.write_both("dvd", src, img, "--label", "ROM_CONTENT", "--no-manifest")

    def test_escaped_sum_names(self):
        # udfkit#17: an image name with a backslash or a newline is escaped
        # in IMAGE.sha256 as GNU sha256sum does, and read back by verify
        src = self.path("disc")
        fake_video_ts(src, {"VIDEO_TS.IFO": 1, "VTS_01_0.IFO": 1, "VTS_01_1.VOB": 2})
        for name in ("back\\slash.iso", "new\nline.iso", "\\\n\\n.iso"):
            img = self.path(name)
            self.write_both("dvd", src, img, "--label", "ESCAPED")
            with open(self.rust_files[img + ".sha256"], "rb") as f:
                self.assertTrue(f.read().startswith(b"\\"))
            shutil.copy(self.rust_files[img], img)
            shutil.copy(self.rust_files[img + ".sha256"], img + ".sha256")
            shutil.copy(self.rust_files[img + ".manifest.json"], img + ".manifest.json")
            rc, _, _ = self.same(["verify", img, "--json"])
            self.assertEqual(rc, 0)

    def test_labels(self):
        src, img = self.path("disc"), self.path("d.iso")
        fake_video_ts(src, {"VIDEO_TS.IFO": 1})
        self.write_both("dvd", src, img, "--label", "ABCDEFGHIJKLMNOPQRSTUVWXYZ012345")
        self.write_both("dvd", src, img, "--label", "SAKURA_2026", "--udf-label",
                        "さくら幼稚園 2026年 発表会 Ballet")
        self.write_both("dvd", src, img, "--label", "SAKURA_2026", "--udf-label", "Café")
        self.write_both("dvd", src, img, "--label", "X", "--udf-label", "x" * 32)
        self.write_both("dvd", src, img, "--label", "X", "--udf-lab", "  padded  ")

    def test_lowercase_and_output_inside_source(self):
        src = self.path("disc")
        _write(os.path.join(src, "VIDEO_TS", "video_ts.ifo"), bytes(SECTOR))
        _write(os.path.join(src, "VIDEO_TS", "vts_01_0.ifo"), bytes(SECTOR))
        _write(os.path.join(src, "VIDEO_TS", "Vts_01_1.Vob"), bytes(3 * SECTOR))
        img = os.path.join(src, "disc.iso")
        self.write_both("dvd", src, img, "--label", "INSIDE",
                        prepare=lambda: _write(img, b"old image"))
        inside = os.path.join(src, "VIDEO_TS", "x.iso")
        self.write_both("dvd", src, inside, "--label", "INSIDE", "--no-manifest",
                        prepare=lambda: _write(inside, bytes(SECTOR)))

    def test_relative_paths(self):
        fake_video_ts(self.path("disc"), {"VIDEO_TS.IFO": 1, "VTS_01_0.IFO": 1,
                                          "VTS_01_1.VOB": 2})
        os.makedirs(self.path("out"))
        self.same(["dvd", "disc/", "out/../out/./d.iso", "--label", "REL"],
                  self.image_outputs(self.path("out", "d.iso")))
        self.same(["dvd", "./disc", "d.iso", "--label", "REL", "--ecc"],
                  self.image_outputs(self.path("d.iso")))

    def test_now(self):
        # without a fixed date both stamp the current time: the same sizes
        src, img = self.path("disc"), self.path("d.iso")
        fake_video_ts(src, {"VIDEO_TS.IFO": 1})
        results = []
        for impl in ("py", "rs"):
            rc, out, err = self.run_impl(impl, ["dvd", src, img, "--label", "NOW"], date=None)
            self.assertEqual((rc, err), (0, b""))
            results.append((out, os.path.getsize(img)))
        self.assertEqual(results[0], results[1])

    def test_errors(self):
        src, img = self.path("disc"), self.path("d.iso")
        outs = self.image_outputs(img)
        os.makedirs(src)
        self.same(["dvd", src, img, "--label", "X"], outs)                     # no VIDEO_TS
        self.same(["dvd", self.path("missing"), img, "--label", "X"], outs)
        fake_video_ts(src, {"VIDEO_TS.IFO": 1})
        for bad in ("my disc", "x" * 33, "", "lower", "ÄB", "it's", 'say "x"', "tab\tx"):
            self.same(["dvd", src, img, "--label", bad], outs)
        for bad in ("", "   ", "x" * 33, "tab\there", "emoji \U0001F483", "nbsp\u00a0",
                    "zero\u200bwidth", "new\nline", "\u3000"):
            self.same(["dvd", src, img, "--label", "X", "--udf-label", bad], outs)
        # udfkit#17: a sidecar that cannot be written is a UdfError naming it
        for sidecar in (img + ".sha256", img + ".manifest.json"):
            self.same(["dvd", src, img, "--label", "X"], (img,),
                      prepare=lambda: os.makedirs(sidecar, exist_ok=True))
            os.rmdir(sidecar)
            for other in outs[1:]:
                if os.path.isfile(other):
                    os.remove(other)
        # the output folder does not exist: Python ends in a traceback
        self.same(["dvd", src, self.path("nowhere", "d.iso"), "--label", "X"], traceback=True)
        self.same(["dvd", src, self.tmp, "--label", "X", "--no-manifest"], traceback=True)

    def test_tree_errors(self):
        def case(name, build_tree, label="X"):
            src = self.path(name)
            fake_video_ts(src, {"VIDEO_TS.IFO": 1})
            build_tree(src)
            img = self.path(name + ".iso")
            self.same(["dvd", src, img, "--label", label], self.image_outputs(img))

        case("big", lambda s: sparse(os.path.join(s, "VIDEO_TS", "VTS_01_1.VOB"),
                                     (1 << 30) + SECTOR))
        case("not83", lambda s: _write(os.path.join(s, "VIDEO_TS", "notes.text"), b"x"))
        case("not83b", lambda s: _write(os.path.join(s, "VIDEO_TS", "Café.IFO"), b"x"))
        case("folder", lambda s: os.makedirs(os.path.join(s, "VIDEO_TS", "SUB")))
        case("deep", lambda s: _write(os.path.join(s, *"abcdefgh", "x.txt"), b"x"))
        case("noifo", lambda s: _write(os.path.join(s, "VIDEO_TS", "VTS_01_1.VOB"), b"x"))
        case("audio", lambda s: _write(os.path.join(s, "AUDIO_TS"), b"a file"))
        case("long", lambda s: _write(os.path.join(s, "n" * 255), b"x"))
        case("longdir", lambda s: os.makedirs(os.path.join(s, "d" * 255)))

        def twins(s):
            _write(os.path.join(s, "VIDEO_TS", "vts_01_0.ifo"), b"a")
            _write(os.path.join(s, "VIDEO_TS", "VTS_01_0.IFO"), b"b")   # (one file where case is ignored)
        case("twins", twins)
        src = self.path("conflict")
        ifo_video_ts(src, vmg_last=2)
        self.same(["dvd", src, self.path("c.iso"), "--label", "X"], self.image_outputs(self.path("c.iso")))
        src = self.path("conflict2")
        ifo_video_ts(src, vts_start=1)
        self.same(["dvd", src, self.path("c.iso"), "--label", "X"], self.image_outputs(self.path("c.iso")))

    @unittest.skipUnless(have("ffmpeg", "dvdauthor", "genisoimage"),
                         "needs ffmpeg, dvdauthor and genisoimage")
    def test_real_disc(self):
        # a real VIDEO_TS (ffmpeg + dvdauthor): the same image from both, and
        # the Rust one has genisoimage's size and UDF sector map
        mpg = self.path("t.mpg")
        subprocess.run(["ffmpeg", "-hide_banner", "-v", "error", "-y", "-f", "lavfi", "-i",
                        "testsrc2=size=720x480:rate=30000/1001:duration=3", "-f", "lavfi", "-i",
                        "sine=d=3:r=48000", "-target", "ntsc-dvd", "-shortest", mpg], check=True)
        src = self.path("disc")
        env = dict(os.environ, VIDEO_FORMAT="NTSC")
        for args in (["-t", mpg], ["-T"]):
            subprocess.run(["dvdauthor", "-o", src] + args, check=True, env=env,
                           capture_output=True)
        img = self.path("udfkit.iso")
        self.write_both("dvd", src, img, "--label", "SAMPLE_DISC")
        data = self.rust_image(img)
        ref = self.path("genisoimage.iso")
        subprocess.run(["genisoimage", "-quiet", "-dvd-video", "-udf", "-V", "SAMPLE_DISC",
                        "-o", ref, src], check=True)
        self.assertEqual(os.path.getsize(ref), len(data))
        with open(ref, "rb") as f:
            ref_files, _, ref_part = read_udf(self, f.read())
        files, _, part = read_udf(self, data)
        self.assertEqual((files, part), (ref_files, ref_part))

    @unittest.skipUnless(have("isoinfo"), "isoinfo not installed")
    def test_isoinfo_reads_rust_image(self):
        src, img = self.path("disc"), self.path("d.iso")
        sizes = fake_video_ts(src)
        _write(os.path.join(src, "Extras", "Read me.txt"), b"fictional\n")
        self.same(["dvd", src, img, "--label", "ISOINFO_TEST", "--no-manifest"], (img,))
        rust = self.rust_files[img]
        d = subprocess.run(["isoinfo", "-d", "-i", rust], capture_output=True, text=True,
                           check=True).stdout
        self.assertIn("Volume id: ISOINFO_TEST\n", d)
        for name in sizes:
            out = subprocess.run(["isoinfo", "-i", rust, "-x", f"/VIDEO_TS/{name};1"],
                                 capture_output=True, check=True).stdout
            with open(os.path.join(src, "VIDEO_TS", name), "rb") as f:
                self.assertEqual(out, f.read(), name)


class TestBlurayParity(ParityCase):
    def make_bd(self, src):
        files = {
            "BDMV/index.bdmv": b"INDX0200" + bytes(100),
            "BDMV/MovieObject.bdmv": b"MOBJ0200" + bytes(30),
            "BDMV/STREAM/00001.m2ts": bytes((i * 7) & 0xFF for i in range(192 * 5000)),
            "BDMV/STREAM/00002.m2ts": bytes(range(256)) * 24,       # exactly 3 sectors
            "BDMV/PLAYLIST/00001.mpls": b"MPLS0200",
            "BDMV/AUXDATA/empty.bin": b"",
            "CERTIFICATE/BACKUP/.hidden": b"not on the disc",
            "Extras/日本語.txt": "ファイル名".encode("utf-8"),
        }
        for rel, data in files.items():
            _write(os.path.join(src, rel), data)
        os.makedirs(os.path.join(src, "BDMV", "JAR"))
        return files

    def test_bluray(self):
        src, img = self.path("bd"), self.path("bd.iso")
        files = self.make_bd(src)
        self.write_both("bluray", src, img, "--label", "MY_BD")
        self.write_both("bluray", src, img, "--label", "SAKURA_2026", "--udf-label",
                        "さくら幼稚園 2026年 発表会")
        self.write_both("bluray", src, img, "--no-manifest", "--label", "B")

    @unittest.skipUnless(udfread_sim.load_library(), "libudfread not installed")
    def test_libudfread_reads_rust_image(self):
        src, img = self.path("bd"), self.path("bd.iso")
        files = self.make_bd(src)
        self.same(["bluray", src, img, "--label", "B", "--udf-label", "Blu-ray ブルーレイ"],
                  self.image_outputs(img))
        with udfread_sim.Image(udfread_sim.load_library(), self.rust_files[img]) as image:
            self.assertEqual(image.volume_id(), "B")          # (the primary volume label)
            for rel, data in files.items():
                expected = None if rel.endswith(".hidden") else data
                self.assertEqual(image.read("/" + rel), expected, rel)

    def test_errors(self):
        src, img = self.path("bd"), self.path("bd.iso")
        outs = self.image_outputs(img)
        os.makedirs(os.path.join(src, "NOT_BDMV"))
        self.same(["bluray", src, img, "--label", "X"], outs)
        self.same(["bluray", self.path("missing"), img, "--label", "X"], outs)
        _write(os.path.join(src, "BDMV"), b"a file, not a folder")
        self.same(["bluray", src, img, "--label", "X"], outs)
        os.remove(os.path.join(src, "BDMV"))
        self.make_bd(src)
        self.same(["bluray", src, img, "--label", "bad label"], outs)
        self.same(["bluray", src, img, "--label", "X", "--udf-label", "\U0001F483"], outs)
        _write(os.path.join(src, "Extras", "\u03b1" * 127 + "x"), b"name too long for UDF")
        self.same(["bluray", src, img, "--label", "X"], outs)
        shutil.rmtree(os.path.join(src, "Extras"))
        self.same(["bluray", src, self.path("nowhere", "bd.iso"), "--label", "X"],
                  traceback=True)


class TestLargestParity(ParityCase):
    def test_largest(self):
        # the largest fixture: a 1 GiB title VOB (two UDF extents), a DVD-ROM
        # file and a Blu-ray stream just over one extent (BD_EXTENT)
        src, img = self.path("disc"), self.path("d.iso")
        fake_video_ts(src, {"VIDEO_TS.IFO": 1, "VTS_01_0.IFO": 1, "VTS_01_0.BUP": 1})
        gib = 1 << 30
        sparse(os.path.join(src, "VIDEO_TS", "VTS_01_1.VOB"), gib,
               (0, MAX_EXTENT - 4096, gib // 2, gib - 65536))
        sparse(os.path.join(src, "VIDEO_TS", "VTS_01_2.VOB"), 300 * (1 << 20) + 1234, (0,))
        self.write_both("dvd", src, img, "--label", "LARGEST", "--ecc")
        bd, bimg = self.path("bd"), self.path("bd.iso")
        _write(os.path.join(bd, "BDMV", "index.bdmv"), b"INDX0200" + bytes(100))
        sparse(os.path.join(bd, "BDMV", "STREAM", "00001.m2ts"), BD_EXTENT + 5000,
               (0, BD_EXTENT - 1000))
        self.write_both("bluray", bd, bimg, "--label", "LARGEST_BD")


class TestInfoVerifyParity(ParityCase):
    def setUp(self):
        super().setUp()
        self.src, self.img = self.path("disc"), self.path("d.iso")
        fake_video_ts(self.src)
        rc, _, err = self.run_impl("rs", ["dvd", self.src, self.img, "--label", "MY_DISC",
                                          "--udf-label", "発表会 Café"])
        self.assertEqual((rc, err), (0, b""))
        with open(self.img + ".manifest.json", encoding="utf-8") as f:
            import json
            self.doc = json.load(f)

    def flip(self, offset):
        with open(self.img, "r+b") as f:
            f.seek(offset)
            b = f.read(1)
            f.seek(offset)
            f.write(bytes([b[0] ^ 0xFF]))

    def test_info(self):
        self.same(["info", self.img])
        bd = self.path("bd")
        _write(os.path.join(bd, "BDMV", "index.bdmv"), b"INDX0200")
        self.run_impl("py", ["bluray", bd, self.path("bd.iso"), "--label", "BD",
                             "--udf-label", "ブルーレイ"])
        self.same(["info", self.path("bd.iso")])
        self.same(["info", "d.iso"])
        # images that are not quite images
        odd = self.path("odd.bin")
        _write(odd, b"")
        self.same(["info", odd])
        _write(odd, bytes(100))
        self.same(["info", odd])
        pvd = bytearray(SECTOR)
        pvd[0:6] = b"\x01CD001"
        pvd[40:72] = b"NAME \xe9\xff\x00 ".ljust(32, b"\x00")
        _write(odd, bytes(16 * SECTOR) + pvd)
        self.same(["info", odd])
        avdp = bytearray(SECTOR)
        struct.pack_into("<HII", avdp, 0, 2, 0, 0)
        struct.pack_into("<II", avdp, 16, 3 * SECTOR, 300)
        pv, lv = bytearray(SECTOR), bytearray(SECTOR)
        struct.pack_into("<H", pv, 0, 1)
        pv[24:56] = bytes([16]) + "ア".encode("utf-16-be") + b"\xd8\x00\x00\x41\xdc" \
            + bytes(23) + bytes([9])
        struct.pack_into("<H", lv, 0, 6)
        lv[84:212] = bytes([8]) + "Caf\xe9\x01".encode("latin-1") + bytes(122) + bytes([200])
        _write(odd, bytes(16 * SECTOR) + pvd + bytes(239 * SECTOR) + avdp + bytes(43 * SECTOR)
               + pv + lv)
        self.same(["info", odd], traceback=True)      # (the descriptor sequence is cut short)
        with open(odd, "ab") as f:
            f.write(bytes(SECTOR))
        self.same(["info", odd])
        self.same(["info", self.path("missing.iso")], traceback=True)

    def test_verify(self):
        self.same(["verify", self.img])
        self.same(["verify", self.img, "--json"])
        self.same(["verify", "d.iso", "--js"])
        os.remove(self.img + ".sha256")
        self.same(["verify", self.img, "--json"])
        with open(self.img + ".sha256", "w", encoding="utf-8") as f:
            f.write("0" * 64 + "  d.iso\n")
        self.same(["verify", self.img])
        self.same(["verify", self.img, "--json"])
        with open(self.img + ".sha256", "w", encoding="utf-8") as f:
            f.write(f"\u3000{self.doc['sha256']}\u3000d.iso\r\n")
        self.same(["verify", self.img])
        # udfkit#17: GNU's escaped record (a leading backslash), and a
        # .sha256 file that is not UTF-8
        for text in (f"\\{self.doc['sha256']}  d\\\\.iso\n", f"\\{self.doc['sha256']}  a\\nb\n",
                     f"\\{'0' * 64}  d.iso\n", "\\\n", "\\",
                     f"{self.doc['sha256']}  x\\y.iso\n"):
            with open(self.img + ".sha256", "w", encoding="utf-8", newline="") as f:
                f.write(text)
            self.same(["verify", self.img])
            self.same(["verify", self.img, "--json"])
        for raw in (b"\xff" + self.doc["sha256"].encode() + b"  d.iso\n",
                    self.doc["sha256"].encode() + b"  d\xe3\x81.iso\n", b"\xe3\x81"):
            with open(self.img + ".sha256", "wb") as f:
                f.write(raw)
            self.same(["verify", self.img])
            self.same(["verify", self.img, "--json"])

    def test_damage(self):
        files = {e["path"]: (e["sector"], e["bytes"]) for e in self.doc["files"]}
        sector, size = files["/VIDEO_TS/VTS_01_1.VOB"]
        self.flip(sector * SECTOR + size // 2)
        self.same(["verify", self.img])
        self.same(["verify", self.img, "--json"])
        sector, size = files["/VIDEO_TS/VIDEO_TS.IFO"]
        self.flip(sector * SECTOR)
        self.same(["verify", self.img, "--json"])
        self.flip(sector * SECTOR)
        self.flip(sector * SECTOR + size // 2)
        self.flip(16 * SECTOR + 100)
        self.same(["verify", self.img])
        self.flip(16 * SECTOR + 100)
        self.same(["verify", self.img])
        with open(self.img, "r+b") as f:
            f.truncate(self.doc["bytes"] - 10 * SECTOR)
        self.same(["verify", self.img])
        self.same(["verify", self.img, "--json"])
        self.same(["verify", self.path("missing.iso"), "--manifest", self.img + ".manifest.json"])
        self.same(["verify", self.tmp, "--manifest", self.img + ".manifest.json"])

    def test_manifests(self):
        other = self.path("elsewhere.json")
        shutil.copy(self.img + ".manifest.json", other)
        self.same(["verify", self.img, "--manifest", other])
        self.same(["verify", self.img, "--manifest", "elsewhere.json", "--json"])
        self.same(["verify", self.img, "--manifest", self.path("none.json")])
        self.same(["verify", self.img, "--manifest", self.tmp])
        import json
        good = json.dumps(self.doc)
        first = dict(self.doc["files"][0])
        texts = [
            "", "garbage", "{}", "[]", "{} x", '{"format": "udfkit-manifest/1"}',
            '\ufeff{"format": "udfkit-manifest/1"}', "{\n  \"a\" 1\n}", '{"a": "b\\x"}',
            '{"a": "\\u12"}', '{"a": "x', "[1, 2", '{"a": 1 "b": 2}', "\r\n\r\n  garbage",
            good.replace('"sha256": "', '"sha256": 7, "x": "', 1),
        ]
        docs = [
            dict(self.doc, files={}), dict(self.doc, files=""), dict(self.doc, files="x"),
            dict(self.doc, files=[]), dict(self.doc, files=None), dict(self.doc, bytes="  4_096 "),
            dict(self.doc, bytes=1.5), dict(self.doc, bytes=True), dict(self.doc, bytes=None),
            dict(self.doc, bytes="0x10"), dict(self.doc, sha256=None),
            dict(self.doc, sha256=[1, "a", {"k": None}]), dict(self.doc, sha256=1e20),
            {k: v for k, v in self.doc.items() if k != "sha256"},
            dict(self.doc, files=[dict(first, sector=str(first["sector"]))]),
            dict(self.doc, files=[dict(first, sector=first["sector"] + 0.75)]),
            dict(self.doc, files=[dict(first, sector=-3, bytes=10 ** 7)]),
            dict(self.doc, files=[first, first, dict(first, sha256="0")]),
            dict(self.doc, files=[{k: v for k, v in first.items() if k != "path"}]),
            dict(self.doc, files=[{k: v for k, v in first.items() if k != "sha256"}]),
            dict(self.doc, files=[[1, 2]]),
            dict(self.doc, files=[dict(first, sector=None)]),
            dict(self.doc, format="udfkit-manifest/2"),
        ]
        texts += [json.dumps(d) for d in docs]
        if sys.version_info >= (3, 13):
            texts += ['{"a": 1,}', "[1, 2, ]"]   # (older Pythons word these differently)
        bad_utf8 = [b'{"a": "\xff"}', b'{"a": "\xe3\x81"}', b"\xe3\x81A"]
        for t in texts + bad_utf8:
            with open(other, "wb") as f:
                f.write(t if isinstance(t, bytes) else t.encode("utf-8"))
            self.same(["verify", self.img, "--manifest", other])
            self.same(["verify", self.img, "--manifest", other, "--json"])


class TestCommandLineParity(ParityCase):
    def test_usage(self):
        cases = [
            [], ["-h"], ["--help"], ["--he"], ["--version"], ["--v"], ["--version=1"],
            ["dvd", "-h"], ["bluray", "--help"], ["verify", "-h"], ["info", "-h"],
            ["contract", "-h"], ["contract"], ["contract", "--json"], ["contract", "--j"],
            ["foo"], ["Dvd"], ["dvd"], ["dvd", "a"], ["dvd", "a", "b"], ["dvd", "a", "b", "--label"],
            ["dvd", "a", "b", "--label", "X", "--bogus"], ["info", "a", "b"],
            ["dvd", "a", "b", "--label", "-X"], ["dvd", "--label"], ["--bogus"],
            ["--bogus", "dvd", "a", "b", "--label", "X", "--zz", "q"], ["verify"],
            ["dvd", "a", "b", "c", "--label", "X"], ["dvd", "a", "--label", "X", "b", "c"],
            ["dvd", "a", "b", "--label", "X", "--ecc=1"], ["dvd", "a", "b", "--label=X", "-hx"],
            ["dvd", "-x", "a", "b", "--label", "X"], ["contract", "x"], ["contract", "--json=no"],
            ["dvd", "a", "b", "--label", "-5"], ["dvd", "a", "b", "--label", "a b"],
            ["bluray", "a", "b", "--label", "X", "--ecc"], ["verify", "x", "--manifest"],
            ["-h", "foo"], ["dvd", "-h", "--label"], ["dvd", "-h-x"], ["dvd", "-hhx"],
            ["dvd", "a", "b", "--label", "X", "--label", "Y"], ["\u00e9t\u00e9"],
        ]
        for args in cases:
            self.same(args)
        self.same(["info", "--", "-x"], traceback=True)


if __name__ == "__main__":
    unittest.main()
