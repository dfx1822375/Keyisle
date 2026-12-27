#!/usr/bin/env python3
"""Render local submission files from the final release hashes. Never publish."""
import argparse
import hashlib
import json
from pathlib import Path
import re

import yaml

ROOT = Path(__file__).resolve().parents[1]
REPO = 'https://github.com/dfx1822375/Keyisle'
IDENTIFIER = 'dfx1822375.Keyisle'
DESCRIPTION = 'Offline password manager with TOTP and Quick Fill for Windows.'


def generate(version, release, output):
    if not re.fullmatch(r'(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}', version):
        raise ValueError('Expected X.Y.Z')
    setup = f'Keyisle-{version}-Setup-x64.exe'
    portable = f'Keyisle-{version}-Windows-x64-portable.zip'
    hashes = {}
    for line in (release / 'SHA256SUMS').read_text(encoding='utf-8').splitlines():
        match = re.fullmatch(r'([0-9a-fA-F]{64}) [ *]([^/\\\s]+)', line)
        if not match or match[2] in hashes:
            raise ValueError('Invalid or duplicate SHA256SUMS entry')
        hashes[match[2]] = match[1].lower()
    for filename in (setup, portable):
        if filename not in hashes:
            raise ValueError(f'Missing {filename}')
        asset = release / filename
        if asset.exists():
            with asset.open('rb') as stream:
                if hashlib.sha256(stream.read()).hexdigest() != hashes[filename]:
                    raise ValueError(f'Checksum mismatch for {filename}')

    base = f'{REPO}/releases/download/v{version}/'
    common = dict(PackageIdentifier=IDENTIFIER, PackageVersion=version, ManifestVersion='1.6.0')
    docs = {
        '': dict(ManifestType='version', DefaultLocale='en-US'),
        '.installer': dict(ManifestType='installer', InstallerType='nullsoft', Scope='user',
                           UpgradeBehavior='install', InstallerSwitches=dict(Silent='/S', SilentWithProgress='/S'),
                           Installers=[dict(Architecture='x64', InstallerUrl=base + setup,
                                            InstallerSha256=hashes[setup].upper())]),
    }
    for locale, description in [('en-US', DESCRIPTION), ('zh-CN', '支持离线两步验证和快捷填充的 Windows 本地密码管理器。')]:
        docs['.locale.' + locale] = dict(
            ManifestType='defaultLocale' if locale == 'en-US' else 'locale',
            PackageLocale=locale, Publisher='dfx1822375', PackageName='Keyisle', License='MIT',
            ShortDescription=description, ReleaseNotesUrl=f'{REPO}/releases/tag/v{version}')
    folder = output / 'winget/manifests/d/dfx1822375/Keyisle' / version
    folder.mkdir(parents=True, exist_ok=True)
    for suffix, fields in docs.items():
        body = yaml.safe_dump(common | fields, sort_keys=False, allow_unicode=True)
        (folder / f'{IDENTIFIER}{suffix}.yaml').write_text(body, encoding='utf-8', newline='\n')

    template = REPO + '/releases/download/v$version/'
    scoop = dict(version=version, description=DESCRIPTION, homepage=REPO, license='MIT',
                 architecture={'64bit': dict(url=base + portable, hash=hashes[portable])},
                 bin=['Keyisle.exe'], shortcuts=[['Keyisle.exe', 'Keyisle']],
                 checkver=dict(github=REPO),
                 autoupdate=dict(architecture={'64bit': dict(
                     url=template + 'Keyisle-$version-Windows-x64-portable.zip',
                     hash=dict(url=template + 'SHA256SUMS', regex=r'(?m)^([a-fA-F0-9]{64})  $basename\r?$'))}))
    (output / 'scoop').mkdir(parents=True, exist_ok=True)
    (output / 'scoop/keyisle.json').write_text(json.dumps(scoop, indent=4) + '\n', encoding='utf-8', newline='\n')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--version', default=re.search(r'(?m)^version = "([^"]+)"', (ROOT / "Cargo.toml").read_text())[1])
    parser.add_argument('--release-dir', type=Path)
    parser.add_argument('--output', type=Path, default=ROOT / 'packaging')
    args = parser.parse_args()
    generate(args.version, args.release_dir or ROOT / 'release' / ('v' + args.version), args.output)
