from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
from pathlib import Path
import runpy
import tempfile
import unittest


checker = runpy.run_path(str(Path(__file__).with_name("check-windows-crt-imports.py")))
sample_pe = checker["sample_pe"]
forbidden_imports = checker["forbidden_imports"]
main = checker["main"]


class WindowsCrtImportsTests(unittest.TestCase):
    def test_allowed_and_absent_imports(self):
        self.assertEqual(forbidden_imports(sample_pe(None)), [])
        self.assertEqual(forbidden_imports(sample_pe(b"KERNEL32.dll", b"USER32.dll")), [])

    def test_both_import_directories_and_case_insensitive_wildcards(self):
        pe = sample_pe(b"Vcruntime140_1.DlL", b"MSVCP140_ATOMIC_WAIT.dll")
        self.assertCountEqual(
            forbidden_imports(pe), ["Vcruntime140_1.DlL", "MSVCP140_ATOMIC_WAIT.dll"]
        )

    def test_legacy_delay_descriptor_uses_a_virtual_address(self):
        name = b"api-ms-win-crt-heap-l1-1-0.dll"
        pe = sample_pe(None, name, legacy_delay=True)
        self.assertEqual(forbidden_imports(pe), [name.decode("ascii")])

    def test_import_directory_requires_terminator(self):
        pe = sample_pe(b"KERNEL32.dll")
        pe[0x214:0x228] = pe[0x200:0x214]
        with self.assertRaisesRegex(ValueError, "unterminated PE import directory"):
            forbidden_imports(pe)

    def test_command_reports_each_bad_file_and_fails_closed(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            allowed = root / "allowed.exe"
            forbidden = root / "forbidden.dll"
            broken = root / "broken.exe"
            allowed.write_bytes(sample_pe(b"KERNEL32.dll"))
            forbidden.write_bytes(sample_pe(b"VCRUNTIME140.dll", b"MSVCP140.dll"))
            broken.write_bytes(b"MZ")
            stdout = StringIO()
            stderr = StringIO()
            with redirect_stdout(stdout), redirect_stderr(stderr):
                self.assertEqual(main([str(allowed)]), 0)
                self.assertEqual(main([str(forbidden), str(broken)]), 1)
            self.assertIn("CRT import controls passed.", stdout.getvalue())
            self.assertIn(f"{allowed}: no forbidden CRT imports.", stdout.getvalue())
            for name in ("VCRUNTIME140.dll", "MSVCP140.dll"):
                self.assertIn(f"{forbidden}: forbidden CRT import {name}", stderr.getvalue())
            self.assertIn(f"{broken}: could not check PE imports", stderr.getvalue())


if __name__ == "__main__":
    unittest.main()
