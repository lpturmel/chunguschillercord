#!/usr/bin/env python3
"""Generate the addon from one private source; safely adopt explicit old Lua edits."""
import argparse
import datetime
import json
from pathlib import Path
import shutil
import tempfile
from keystone_allowlist import parse_installed, render, revision, validate

repo = Path(__file__).resolve().parents[1]
parser = argparse.ArgumentParser()
parser.add_argument('--retail', type=Path, default=Path('/Applications/World of Warcraft/_retail_'))
parser.add_argument('--allowlist', type=Path, default=repo / 'config/wow-keystones.json')
parser.add_argument('--check', action='store_true', help='Check generated disk files, not the running game')
parser.add_argument('--adopt-installed-allowlist', action='store_true', help='Migrate exact user-edited installed Lua entries into the canonical JSON, then generate')
args = parser.parse_args()
if args.check and args.adopt_installed_allowlist:
    parser.error('--check cannot modify/adopt a source')
retail = args.retail.resolve(strict=True)
if retail.name != '_retail_': raise SystemExit('Select the actual _retail_ installation')
addons = retail / 'Interface/AddOns'
if not addons.is_dir() or addons.is_symlink(): raise SystemExit('Expected Retail Interface/AddOns')
target = addons / 'CCCKeyRecorder'
if target.is_symlink() or args.allowlist.is_symlink(): raise SystemExit('Refusing symlink target/source')
installed = target / 'Allowlist.lua'
if installed.is_symlink(): raise SystemExit('Refusing symlink allowlist')
try:
    old, declared = parse_installed(installed.read_text()) if installed.exists() else (None, None)
    if args.adopt_installed_allowlist:
        if old is None: raise ValueError('No installed Lua allowlist to adopt')
        config = old
    else:
        if args.allowlist.stat().st_size > 65536: raise ValueError('Source too large')
        config = json.loads(args.allowlist.read_text()); validate(config)
        # A generated old revision may be safely replaced after a JSON edit.
        # Manual Lua additions/removals must first be adopted, never silently erased.
        if old is not None and old != config and declared != revision(old):
            raise ValueError('Installed Lua has independent edits. Use --adopt-installed-allowlist to preserve them, or reconcile manually.')
    allow_lua = render(config)
except (ValueError, OSError) as e:
    raise SystemExit(str(e))
contents = {name: (repo / 'addon/CCCKeyRecorder' / name).read_bytes() for name in ('CCCKeyRecorder.toc', 'Recorder.lua')}
contents['Allowlist.lua'] = allow_lua.encode()
if args.check:
    for name, content in contents.items():
        p = target / name
        if p.is_symlink() or not p.is_file() or p.read_bytes() != content:
            raise SystemExit('Generated addon differs: ' + name + '. Re-run installer; game loads it only at a safe reload/login.')
    print('Source allowed characters:', len(config['characters']), '| generated disk revision:', revision(config))
    print('Installed files match. Running WoW state requires a flushed export revision; this is not a live-game check.')
else:
    backup = repo / '.wow-addon-backups' / datetime.datetime.now(datetime.timezone.utc).strftime('%Y%m%dT%H%M%S%fZ')
    backup.mkdir(parents=True)
    if target.exists(): shutil.copytree(target, backup / 'addon', symlinks=True)
    if args.allowlist.exists(): shutil.copy2(args.allowlist, backup / 'source-before.json')
    if args.adopt_installed_allowlist:
        args.allowlist.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.NamedTemporaryFile('w',dir=args.allowlist.parent,delete=False) as f:
            json.dump(config,f,ensure_ascii=False,indent=2);f.write('\n');name=f.name
        Path(name).replace(args.allowlist)
        print('Adopted exact installed Lua entries into:', args.allowlist)
    target.mkdir(exist_ok=True)
    for name, content in contents.items():
        dest=target/name
        if dest.is_symlink(): raise SystemExit('Refusing symlink addon file')
        dest.write_bytes(content)
    print('Backup:', backup)
    print('Single maintained source:', args.allowlist)
    print('Allowed characters:', len(config['characters']), '| revision:', revision(config))
    print('Generated addon on disk. No WoW reload performed. Safely reload/login later to load; restart companion after binary changes.')
