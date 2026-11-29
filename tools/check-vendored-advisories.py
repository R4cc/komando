"""Check Komando's vendored crates against the RustSec advisory database.

cargo-deny matches advisories only to crates from a registry, so it skips the crates patched
in from vendor/ ([patch.crates-io] in Cargo.toml). This checks each one's upstream version
instead. Advisories ignored in deny.toml are ignored here too.

Usage: python3 tools/check-vendored-advisories.py <advisory-db checkout>
(git clone --depth 1 https://github.com/rustsec/advisory-db)
"""
import pathlib
import re
import sys
import tomllib

ROOT = pathlib.Path(__file__).resolve().parents[1]
# Notices that are reported but don't fail the check, as cargo-deny treats a dependency's.
WARN_ONLY = {'unmaintained', 'notice'}


def parse_version(text):
    core, _, pre = text.strip().partition('-')
    core = core.partition('+')[0]
    parts = [int(p) for p in core.split('.')]
    return parts, pre


def key(parts, pre):
    """Sort key for a full version: a pre-release comes before its release."""
    nums = (parts + [0, 0, 0])[:3]
    ids = tuple((0, int(i), '') if i.isdigit() else (1, 0, i) for i in pre.split('.')) if pre else ()
    return (*nums, 0 if pre else 1, ids)


def satisfies(comparator, version):
    """Whether `version` (a key) meets one Cargo comparator, such as ">= 0.4.2" or "^1.2"."""
    m = re.fullmatch(r'\s*(>=|<=|>|<|=|\^|~)?\s*([0-9][0-9A-Za-z.+-]*)\s*', comparator)
    if not m:
        raise ValueError(f'unsupported version requirement: {comparator!r}')
    op, (parts, pre) = m.group(1) or '^', parse_version(m.group(2))
    given = len(parts)
    full = key(parts, pre)

    def bump(index):
        nums = (parts + [0, 0, 0])[:3]
        return key(nums[:index] + [nums[index] + 1] + [0] * (2 - index), '')

    # The first version past everything `parts` names: past 1.2 is 1.3.0.
    past = bump(given - 1)
    if op == '=':
        return version == full if given == 3 else full <= version < past
    if op == '>=':
        return version >= full
    if op == '>':
        return version > full if given == 3 else version >= past
    if op == '<':
        return version < full
    if op == '<=':
        return version <= full if given == 3 else version < past
    if op == '~':
        return full <= version < bump(1 if given > 1 else 0)
    # Caret: the leftmost non-zero part of those given may not change.
    first = next((i for i in range(given) if parts[i] != 0), given - 1)
    return full <= version < bump(first)


def matches(requirement, version):
    v = key(*parse_version(version))
    return all(satisfies(comparator, v) for comparator in requirement.split(','))


def affected(versions, version):
    safe = versions.get('patched', []) + versions.get('unaffected', [])
    return not any(matches(r, version) for r in safe)


def vendored():
    manifest = tomllib.loads((ROOT / 'Cargo.toml').read_text())
    for name, spec in manifest.get('patch', {}).get('crates-io', {}).items():
        if 'path' in spec:
            package = tomllib.loads((ROOT / spec['path'] / 'Cargo.toml').read_text())['package']
            yield package['name'], package['version'], spec['path']


def advisories(db, crate):
    for path in sorted((db / 'crates' / crate).glob('*.md')):
        text = path.read_text()
        front = re.search(r'```toml\n(.*?)\n```', text, re.S)
        if front:
            yield tomllib.loads(front.group(1)), text[front.end():].strip().splitlines()[0].lstrip('# ')


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    db = pathlib.Path(sys.argv[1])
    if not (db / 'crates').is_dir():
        sys.exit(f'{db} is not an advisory-db checkout')
    deny = tomllib.loads((ROOT / 'deny.toml').read_text())
    ignored = {entry['id'] if isinstance(entry, dict) else entry for entry in deny.get('advisories', {}).get('ignore', [])}
    failed = False
    crates = list(vendored())
    for name, version, path in crates:
        for advisory, title in advisories(db, name):
            meta = advisory['advisory']
            if meta.get('withdrawn') or meta['id'] in ignored or not affected(advisory.get('versions', {}), version):
                continue
            kind = meta.get('informational')
            level = 'warning' if kind in WARN_ONLY else 'error'
            failed |= level == 'error'
            print(f'{level}: {name} {version} ({path}): {meta["id"]} {title}')
            print(f'    {meta.get("url") or "https://rustsec.org/advisories/" + meta["id"]}')
            patched = advisory.get('versions', {}).get('patched')
            print(f'    patched: {", ".join(patched) if patched else "no fixed release"}')
    print(f'Checked {len(crates)} vendored crates: {", ".join(f"{n} {v}" for n, v, _ in crates)}.')
    sys.exit(1 if failed else 0)


if __name__ == '__main__':
    main()
