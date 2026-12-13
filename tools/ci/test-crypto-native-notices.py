#!/usr/bin/env python3
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

spec = importlib.util.spec_from_file_location("notices", Path(__file__).with_name("crypto-native-notices.py"))
notices = importlib.util.module_from_spec(spec)
spec.loader.exec_module(notices)


class NativeNotices(unittest.TestCase):
    def test_keeps_attribution_and_license_without_source_code(self):
        block = "/* Copyright synthetic ZETETIC test fixture. Redistribution test terms. */"
        result = notices.sqlcipher_notices(block + "\nint private_code;\n" + block)
        self.assertEqual(result, block + "\n")

    def test_source_without_required_upstream_notice_is_rejected(self):
        with self.assertRaises(ValueError):
            notices.sqlcipher_notices("/* Synthetic irrelevant comment. */ int code;")



class Packages(unittest.TestCase):
    """Synthetic `cargo metadata` packages over synthetic vendored sources."""

    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(lambda: __import__("shutil").rmtree(self.root))

    def package(self, name, relative, text):
        crate = self.root / name
        (crate / relative).parent.mkdir(parents=True, exist_ok=True)
        (crate / relative).write_text(text)
        return {"name": name, "version": "1.0.0", "source": "registry+synthetic",
                "manifest_path": str(crate / "Cargo.toml")}

    def required(self):
        return [
            self.package("sqlcipher-src", "sqlcipher/sqlcipher.c",
                         "/* Copyright synthetic ZETETIC. Redistribution terms. */\nint code;"),
            self.package("openssl-src", "openssl/LICENSE.txt", "Synthetic OpenSSL license.\n"),
        ]

    def test_the_graph_without_aws_lc_writes_the_required_notices_only(self):
        out = self.root / "out"
        records = notices.write_notices({"packages": self.required()}, out)
        self.assertEqual([record["package"] for record in records], ["sqlcipher-src", "openssl-src"])
        self.assertFalse((out / "AWS-LC-LICENSE.txt").exists())
        self.assertEqual(json.loads((out / "components.json").read_text()), records)

    def test_engine_preserves_native_notices_beyond_the_wrapper_licenses(self):
        packages = self.required() + [
            self.package("boring-sys", "deps/boringssl/LICENSE", "Synthetic BoringSSL license.\n"),
            self.package("aws-lc-sys", "aws-lc/LICENSE", "Synthetic AWS-LC license.\n")]
        out = self.root / "out"
        records = {row["package"]: row for row in notices.write_notices({"packages": packages}, out)}
        self.assertEqual(records["boring-sys"]["source_file"], "deps/boringssl/LICENSE")
        self.assertEqual((out / "BoringSSL-LICENSE.txt").read_text(), "Synthetic BoringSSL license.\n")
        self.assertEqual((out / "AWS-LC-LICENSE.txt").read_text(), "Synthetic AWS-LC license.\n")

    def test_aws_lc_back_in_the_graph_brings_its_notice(self):
        packages = self.required() + [
            self.package("aws-lc-sys", "aws-lc/LICENSE", "Synthetic AWS-LC license.\n")]
        out = self.root / "out"
        records = notices.write_notices({"packages": packages}, out)
        self.assertEqual(records[-1]["package"], "aws-lc-sys")
        self.assertEqual((out / "AWS-LC-LICENSE.txt").read_text(), "Synthetic AWS-LC license.\n")

    def test_a_missing_required_or_a_duplicated_package_fails_closed(self):
        sqlcipher, openssl = self.required()
        for packages in ([sqlcipher], [openssl], [sqlcipher, openssl, openssl],
                         [sqlcipher, openssl] + [self.package("aws-lc-sys", "aws-lc/LICENSE", "x\n")] * 2):
            with self.subTest(names=[p["name"] for p in packages]), self.assertRaises(ValueError):
                notices.write_notices({"packages": packages}, self.root / "out")

    def test_an_empty_license_fails(self):
        sqlcipher, _ = self.required()
        empty = self.package("openssl-src", "openssl/LICENSE.txt", " \n")
        with self.assertRaises(ValueError):
            notices.write_notices({"packages": [sqlcipher, empty]}, self.root / "out")


unittest.main()
