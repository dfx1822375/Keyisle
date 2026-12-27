import importlib.util
import json
from pathlib import Path
import re
import tempfile
import unittest

import yaml

spec = importlib.util.spec_from_file_location('manifests', Path(__file__).with_name('generate-package-manifests.py'))
manifests = importlib.util.module_from_spec(spec)
spec.loader.exec_module(manifests)


class Packages(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.setup = 'Keyisle-1.7.0-Setup-x64.exe'
        self.zip = 'Keyisle-1.7.0-Windows-x64-portable.zip'
        self.sums = self.root / 'SHA256SUMS'
        self.lines = 'a' * 64 + '  ' + self.setup + '\n' + 'b' * 64 + '  ' + self.zip + '\n'
        self.sums.write_text(self.lines)

    def generate(self):
        manifests.generate('1.7.0', self.root, self.root)
        return {p.name: p.read_bytes() for p in self.root.rglob('*') if p.suffix in ('.yaml', '.json')}

    def test_manifests(self):
        files = self.generate()
        self.assertEqual(files, self.generate())
        scoop = json.loads(files.pop('keyisle.json'))
        self.assertEqual(scoop['architecture']['64bit']['hash'], 'b' * 64)
        self.assertTrue(scoop['architecture']['64bit']['url'].endswith('/v1.7.0/' + self.zip))
        regex = scoop['autoupdate']['architecture']['64bit']['hash']['regex']
        self.assertEqual(re.search(regex.replace('$basename', re.escape(self.zip)), self.lines)[1], 'b' * 64)
        docs = {d['ManifestType']: d for d in map(yaml.safe_load, files.values())}
        self.assertEqual(set(docs), {'installer', 'version', 'defaultLocale', 'locale'})
        for d in docs.values():
            self.assertEqual(d['ManifestVersion'], '1.6.0')
            self.assertEqual(d['PackageVersion'], '1.7.0')
            self.assertEqual(d['PackageIdentifier'], 'dfx1822375.Keyisle')
        for key in ['defaultLocale', 'locale']:
            self.assertTrue({'PackageName', 'Publisher', 'License', 'ShortDescription', 'ReleaseNotesUrl'} <= docs[key].keys())
        installer = docs['installer']
        self.assertEqual(installer['InstallerSwitches'], dict(Silent='/S', SilentWithProgress='/S'))
        self.assertEqual(installer['Installers'][0]['InstallerSha256'], 'A' * 64)
        self.assertTrue(installer['Installers'][0]['InstallerUrl'].endswith('/v1.7.0/' + self.setup))

    def test_reject_bad_sums_and_tampered_asset(self):
        for bad in ['', self.lines * 2, self.lines[1:], self.lines.replace('1.7', '1.8')]:
            self.sums.write_text(bad)
            with self.assertRaises(ValueError):
                self.generate()
        self.sums.write_text(self.lines)
        (self.root / self.zip).write_bytes(b'wrong')
        with self.assertRaises(ValueError):
            self.generate()

    def test_silent_nsis(self):
        lines = (manifests.ROOT / 'installer/keyisle.nsi').read_text().splitlines()
        for i, line in enumerate(lines):
            if line.strip().startswith('MessageBox '):
                self.assertTrue(lines[i-1].strip().startswith('IfSilent '))
        for code in (10, 11, 12):
            self.assertIn(f'SetErrorLevel {code}', '\n'.join(lines))
