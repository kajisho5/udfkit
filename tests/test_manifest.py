"""The checksum manifest and `verify`: a corrupted byte is named by the file it
belongs to, and checked against sha256sum where that is installed."""

import errno
import hashlib
import io
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from unittest import mock

from udfkit import bluray, dvd, manifest
from udfkit.__main__ import main
from udfkit.errors import UdfError

from .test_dvd import fake_video_ts

SECTOR = 2048


def flip(path, offset):
    with open(path, "r+b") as f:
        f.seek(offset)
        b = f.read(1)
        f.seek(offset)
        f.write(bytes([b[0] ^ 0xFF]))


def run_cli(*args):
    out, err = io.StringIO(), io.StringIO()
    with redirect_stdout(out), redirect_stderr(err):
        rc = main(list(args))
    return rc, out.getvalue(), err.getvalue()


class TestDvdManifest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="udfkit-sum-")
        self.addCleanup(shutil.rmtree, self.tmp, True)
        src = os.path.join(self.tmp, "disc")
        fake_video_ts(src)
        self.img = os.path.join(self.tmp, "d.iso")
        rc, out, _ = run_cli("dvd", src, self.img, "--label", "MY_DISC")
        self.assertEqual(rc, 0)
        self.assertIn(f"{self.img}.manifest.json: written", out)
        with open(self.img + ".manifest.json", encoding="utf-8") as f:
            self.doc = json.load(f)
        self.extents = {e["path"]: (e["sector"], e["bytes"]) for e in self.doc["files"]}

    def test_manifest_contents(self):
        with open(self.img, "rb") as f:
            data = f.read()
        self.assertEqual(self.doc["sha256"], hashlib.sha256(data).hexdigest())
        self.assertEqual(self.doc["bytes"], len(data))
        self.assertEqual(len(self.doc["files"]), 11)
        for e in self.doc["files"]:
            body = data[e["sector"] * SECTOR:e["sector"] * SECTOR + e["bytes"]]
            self.assertEqual(hashlib.sha256(body).hexdigest(), e["sha256"], e["path"])
        with open(self.img + ".sha256", encoding="utf-8") as f:
            self.assertEqual(f.read(), f"{self.doc['sha256']}  d.iso\n")

    def test_clean_image_verifies(self):
        rc, out, err = run_cli("verify", self.img)
        self.assertEqual((rc, err), (0, ""))
        self.assertIn("OK", out)
        self.assertIn("11 files match", out)

    def test_corrupted_byte_names_its_file(self):
        target = "/VIDEO_TS/VTS_01_1.VOB"
        sector, size = self.extents[target]
        flip(self.img, sector * SECTOR + size // 2)
        r = manifest.verify(self.img)
        self.assertFalse(r["ok"])
        self.assertEqual(r["bad_files"], [target])
        self.assertFalse(r["outside_files"])
        rc, _, err = run_cli("verify", self.img)
        self.assertEqual(rc, 1)
        self.assertIn(f"udfkit: {self.img}: {target} does not match the manifest", err)
        self.assertEqual(err.count("does not match"), 1)
        rc, out, _ = run_cli("verify", self.img, "--json")
        self.assertEqual(rc, 1)
        self.assertEqual(json.loads(out)["bad_files"], [target])

    def test_first_and_last_byte_of_a_file(self):
        target = "/VIDEO_TS/VIDEO_TS.IFO"
        sector, size = self.extents[target]
        for offset in (sector * SECTOR, sector * SECTOR + size - 1):
            flip(self.img, offset)
            self.assertEqual(manifest.verify(self.img)["bad_files"], [target])
            flip(self.img, offset)          # back as it was
        self.assertTrue(manifest.verify(self.img)["ok"])

    def test_damage_outside_files(self):
        flip(self.img, 16 * SECTOR + 100)           # the ISO 9660 primary volume descriptor
        r = manifest.verify(self.img)
        self.assertFalse(r["ok"])
        self.assertEqual(r["bad_files"], [])
        self.assertTrue(r["outside_files"])
        rc, _, err = run_cli("verify", self.img)
        self.assertEqual(rc, 1)
        self.assertIn("outside every file", err)

    def test_truncated_image(self):
        with open(self.img, "r+b") as f:
            f.truncate(self.doc["bytes"] - 10 * SECTOR)
        r = manifest.verify(self.img)
        self.assertFalse(r["ok"])
        rc, _, err = run_cli("verify", self.img)
        self.assertEqual(rc, 1)
        self.assertIn("the manifest says", err)

    def test_sha256_file_disagrees(self):
        with open(self.img + ".sha256", "w", encoding="utf-8") as f:
            f.write("0" * 64 + "  d.iso\n")
        r = manifest.verify(self.img)
        self.assertEqual((r["ok"], r["sha256_file"], r["bad_files"]), (False, False, []))

    def test_no_manifest(self):
        os.remove(self.img + ".manifest.json")
        with self.assertRaises(UdfError):
            manifest.verify(self.img)
        rc, _, err = run_cli("verify", self.img)
        self.assertEqual(rc, 1)
        self.assertIn("does not exist", err)

    def test_manifest_elsewhere(self):
        other = os.path.join(self.tmp, "elsewhere.json")
        os.rename(self.img + ".manifest.json", other)
        rc, _, _ = run_cli("verify", self.img, "--manifest", other)
        self.assertEqual(rc, 0)

    def test_not_a_manifest(self):
        with open(self.img + ".manifest.json", "w", encoding="utf-8") as f:
            f.write("{}")
        with self.assertRaises(UdfError):
            manifest.verify(self.img)

    @unittest.skipUnless(shutil.which("sha256sum"), "sha256sum is not installed")
    def test_sha256sum_reads_it(self):
        r = subprocess.run(["sha256sum", "-c", "d.iso.sha256"], cwd=self.tmp,
                           capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)

    def test_no_manifest_flag(self):
        src = os.path.join(self.tmp, "disc")
        img = os.path.join(self.tmp, "n.iso")
        rc, out, _ = run_cli("dvd", src, img, "--label", "N", "--no-manifest")
        self.assertEqual(rc, 0)
        self.assertNotIn("written", out)
        self.assertFalse(os.path.exists(img + ".manifest.json"))
        self.assertFalse(os.path.exists(img + ".sha256"))


class TestSidecars(unittest.TestCase):
    """udfkit#17: sidecar write errors, GNU escaping of the name in the
    .sha256 file, and a .sha256 file that is not UTF-8."""

    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="udfkit-sidecar-")
        self.addCleanup(shutil.rmtree, self.tmp, True)
        src = os.path.join(self.tmp, "disc")
        fake_video_ts(src, {"VIDEO_TS.IFO": 1, "VTS_01_0.IFO": 1, "VTS_01_1.VOB": 3})
        self.img = os.path.join(self.tmp, "d.iso")
        self.extents = dvd.write_image(src, self.img, "SIDECAR")["extents"]

    def copy_as(self, name):
        img = os.path.join(self.tmp, name)
        shutil.copy(self.img, img)
        return img

    def test_sidecar_cannot_be_created(self):
        for sidecar in (manifest.sha256_path(self.img), manifest.manifest_path(self.img)):
            os.mkdir(sidecar)
            with self.assertRaises(UdfError) as cm:
                manifest.write_manifest(self.img, self.extents)
            self.assertEqual(str(cm.exception), f"cannot write {sidecar}: Is a directory")
            os.rmdir(sidecar)
        src = os.path.join(self.tmp, "disc")
        os.remove(self.img + ".sha256")     # (written before the .manifest.json failed)
        os.mkdir(self.img + ".sha256")
        rc, _, err = run_cli("dvd", src, self.img, "--label", "SIDECAR")
        self.assertEqual(rc, 1)
        self.assertIn(f"udfkit: cannot write {self.img}.sha256: Is a directory", err)
        self.assertNotIn("Traceback", err)

    def test_sidecar_cannot_be_written_or_closed(self):
        real_open = open

        class Full(io.StringIO):
            def __init__(self, where):
                super().__init__()
                self.where = where

            def write(self, s):
                if self.where == "write":
                    raise OSError(errno.ENOSPC, os.strerror(errno.ENOSPC))
                return super().write(s)

            def close(self):
                super().close()
                if self.where == "close":
                    raise OSError(errno.EIO, os.strerror(errno.EIO))

        for where, sidecar in (("write", manifest.sha256_path(self.img)),
                               ("close", manifest.sha256_path(self.img)),
                               ("close", manifest.manifest_path(self.img))):
            def fake_open(path, mode="r", *a, **kw):
                if path == sidecar and "w" in mode:
                    return Full(where)
                return real_open(path, mode, *a, **kw)
            with mock.patch("builtins.open", fake_open):
                with self.assertRaises(UdfError) as cm:
                    manifest.write_manifest(self.img, self.extents)
            self.assertTrue(str(cm.exception).startswith(f"cannot write {sidecar}: "),
                            str(cm.exception))

    def test_escaped_names(self):
        for name, line_name in (("a\\b.iso", "a\\\\b.iso"), ("two\nlines.iso", "two\\nlines.iso"),
                                ("both\\\n.iso", "both\\\\\\n.iso")):
            img = self.copy_as(name)
            out_sum, _ = manifest.write_manifest(img, self.extents)
            with open(img, "rb") as f:
                digest = hashlib.sha256(f.read()).hexdigest()
            with open(out_sum, encoding="utf-8", newline="") as f:
                self.assertEqual(f.read(), f"\\{digest}  {line_name}\n")
            self.assertEqual(manifest.read_sum_record(f"\\{digest}  {line_name}\n"),
                             (digest, name))
            r = manifest.verify(img)
            self.assertEqual((r["ok"], r["sha256_file"]), (True, True), name)
            if shutil.which("sha256sum"):
                c = subprocess.run(["sha256sum", "-c", os.path.basename(out_sum)], cwd=self.tmp,
                                   capture_output=True, text=True)
                self.assertEqual(c.returncode, 0, c.stdout + c.stderr)

    def test_plain_names_unchanged(self):
        out_sum, _ = manifest.write_manifest(self.img, self.extents)
        with open(out_sum, encoding="utf-8") as f:
            text = f.read()
        self.assertFalse(text.startswith("\\"))
        digest = text.split()[0]
        self.assertEqual(manifest.read_sum_record(text), (digest, "d.iso"))
        self.assertEqual(manifest.read_sum_record(f"{digest} *d.iso\n"), (digest, "d.iso"))
        self.assertEqual(manifest.read_sum_record(""), (None, None))
        self.assertTrue(manifest.verify(self.img)["sha256_file"])

    @unittest.skipUnless(shutil.which("sha256sum"), "sha256sum is not installed")
    def test_reads_what_sha256sum_writes(self):
        # GNU coreutils' sha256sum escapes a name with a backslash; the BSD
        # one on macOS writes it as it is. verify reads either, and udfkit
        # writes exactly what GNU writes.
        version = subprocess.run(["sha256sum", "--version"], capture_output=True, text=True)
        gnu = version.returncode == 0 and "GNU coreutils" in version.stdout
        if sys.platform.startswith("linux"):
            self.assertTrue(gnu, "expected GNU coreutils' sha256sum on Linux")
        img = self.copy_as("x\\y.iso")
        manifest.write_manifest(img, self.extents)
        with open(manifest.sha256_path(img), encoding="utf-8") as f:
            ours = f.read()
        made = subprocess.run(["sha256sum", "x\\y.iso"], cwd=self.tmp, capture_output=True,
                              text=True, check=True).stdout
        digest = manifest.read_sum_record(ours)[0]
        self.assertEqual(manifest.read_sum_record(made), (digest, "x\\y.iso"))
        if gnu:
            self.assertEqual(ours, made)
        else:
            self.assertEqual(made, f"{digest}  x\\y.iso\n")   # (unescaped)
        with open(manifest.sha256_path(img), "w", encoding="utf-8") as f:
            f.write(made)
        self.assertEqual(manifest.verify(img)["sha256_file"], True)

    def test_sha256_file_not_utf8(self):
        manifest.write_manifest(self.img, self.extents)
        with open(manifest.sha256_path(self.img), "wb") as f:
            f.write(b"\xff\xfe not text  d.iso\n")
        with self.assertRaises(UdfError) as cm:
            manifest.verify(self.img)
        self.assertEqual(str(cm.exception),
                         f"cannot read {self.img}.sha256: 'utf-8' codec can't decode byte 0xff "
                         "in position 0: invalid start byte")
        rc, _, err = run_cli("verify", self.img)
        self.assertEqual(rc, 1)
        self.assertNotIn("Traceback", err)


class TestBlurayManifest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="udfkit-sum-bd-")
        self.addCleanup(shutil.rmtree, self.tmp, True)
        src = os.path.join(self.tmp, "bd")
        files = {"BDMV/index.bdmv": b"INDX0200" + bytes(100),
                 "BDMV/STREAM/00001.m2ts": os.urandom(192 * 300),
                 "BDMV/AUXDATA/empty.bin": b"",
                 "Extras/日本語.txt": "ファイル名".encode("utf-8")}
        for rel, data in files.items():
            path = os.path.join(src, rel)
            os.makedirs(os.path.dirname(path), exist_ok=True)
            with open(path, "wb") as f:
                f.write(data)
        self.img = os.path.join(self.tmp, "bd.iso")
        self.stats = bluray.write_image(src, self.img, "MY_BD")
        manifest.write_manifest(self.img, self.stats["extents"])

    def test_corrupted_byte_names_its_file(self):
        self.assertTrue(manifest.verify(self.img)["ok"])
        target = "/BDMV/STREAM/00001.m2ts"
        sector, size = self.stats["extents"][target]
        flip(self.img, sector * SECTOR + 1234)
        r = manifest.verify(self.img)
        self.assertEqual((r["ok"], r["bad_files"]), (False, [target]))

    def test_unicode_path(self):
        with open(self.img + ".manifest.json", encoding="utf-8") as f:
            self.assertIn("/Extras/日本語.txt", f.read())
        target = "/Extras/日本語.txt"
        sector, _ = self.stats["extents"][target]
        flip(self.img, sector * SECTOR)
        self.assertEqual(manifest.verify(self.img)["bad_files"], [target])


class TestPythonApi(unittest.TestCase):
    def test_write_then_verify(self):
        tmp = tempfile.mkdtemp(prefix="udfkit-sum-api-")
        self.addCleanup(shutil.rmtree, tmp, True)
        src = os.path.join(tmp, "disc")
        fake_video_ts(src)
        img = os.path.join(tmp, "d.iso")
        stats = dvd.write_image(src, img, "API")
        written = manifest.write_manifest(img, stats["extents"])
        self.assertEqual(written, (img + ".sha256", img + ".manifest.json"))
        r = manifest.verify(img)
        self.assertTrue(r["ok"])
        self.assertEqual(r["files"], stats["files"])


if __name__ == "__main__":
    unittest.main()
