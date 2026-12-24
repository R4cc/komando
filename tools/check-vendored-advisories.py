"""Check Komando's vendored crates for security advisories and newer releases.

cargo-deny matches advisories only to crates from a registry, so it skips the crates patched
in from vendor/ ([patch.crates-io] in Cargo.toml). This checks each one's upstream version
instead, against:

- the RustSec advisory database. Advisories ignored in deny.toml are ignored here too.
- the advisories of the crate's own GitHub repository, which RustSec can list late or not at
  all. Those fixed in the vendored copy, or that don't affect Komando, are in
  vendor/advisories.toml.

An advisory fails the check. Newer releases on crates.io are only listed.

Usage: python3 tools/check-vendored-advisories.py <advisory-db checkout>
(git clone --depth 1 https://github.com/rustsec/advisory-db)
Reads crates.io and api.github.com, with the token in $GITHUB_TOKEN if there is one.
"""
import json
import os
import pathlib
import re
import sys
import tomllib
import urllib.error
import urllib.request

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
            yield package, spec['path']


def advisories(db, crate):
    for path in sorted((db / 'crates' / crate).glob('*.md')):
        text = path.read_text()
        front = re.search(r'```toml\n(.*?)\n```', text, re.S)
        if front:
            yield tomllib.loads(front.group(1)), text[front.end():].strip().splitlines()[0].lstrip('# ')


def fetch(url, headers=()):
    request = urllib.request.Request(url, headers={'User-Agent': 'vendored-crate-check', **dict(headers)})
    with urllib.request.urlopen(request, timeout=30) as response:
        return response.read().decode(), response.headers


def github(url):
    """All pages of a GitHub API list."""
    accept = {'Accept': 'application/vnd.github+json'}
    token = os.environ.get('GITHUB_TOKEN')
    entries = []
    while url:
        try:
            body, headers = fetch(url, accept | ({'Authorization': f'Bearer {token}'} if token else {}))
        except urllib.error.HTTPError as error:
            # A workflow's token is for its own repository; what is public needs none.
            if not token or error.code not in (401, 403, 404):
                raise
            token = None
            continue
        entries += json.loads(body)
        following = re.search(r'<([^>]+)>;\s*rel="next"', headers.get('Link') or '')
        url = following and following.group(1)
    return entries


def in_range(text, version):
    """Whether `version` is in a GitHub advisory's range, such as ">= 0.55.0, <0.65.1". Versions
    without an operator are a list of exact ones. A range that can't be read counts."""
    parts = [part.strip() for part in text.split(',') if part.strip()]
    try:
        if parts and all(part[0].isdigit() for part in parts):
            return any(satisfies('=' + part, key(*parse_version(version))) for part in parts)
        return not parts or matches(','.join(parts), version)
    except ValueError:
        return True


def upstream_advisories(package):
    """The published advisories of the crate's own repository that name its vendored version."""
    repository = re.match(r'https://github\.com/([^/]+/[^/]+?)(?:\.git)?(?:/|$)', package.get('repository', ''))
    if not repository:
        sys.exit(f'{package["name"]}: no GitHub repository to read advisories from')
    for advisory in github(f'https://api.github.com/repos/{repository.group(1)}/security-advisories?state=published&per_page=100'):
        named = [v for v in advisory['vulnerabilities'] or [] if (v.get('package') or {}).get('name') == package['name']]
        hit = next((v for v in named if in_range(v.get('vulnerable_version_range') or '', package['version'])), None)
        if hit:
            yield advisory, hit


def newer_releases(name, version):
    lower = name.lower()
    folder = f'{lower[:2]}/{lower[2:4]}' if len(lower) > 3 else f'3/{lower[0]}' if len(lower) == 3 else str(len(lower))
    body, _ = fetch(f'https://index.crates.io/{folder}/{lower}')
    releases = [json.loads(line) for line in body.splitlines()]
    current = key(*parse_version(version))
    stable = [r['vers'] for r in releases if not r['yanked'] and '-' not in r['vers']]
    return sorted((v for v in stable if key(*parse_version(v)) > current), key=lambda v: key(*parse_version(v)))


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    db = pathlib.Path(sys.argv[1])
    if not (db / 'crates').is_dir():
        sys.exit(f'{db} is not an advisory-db checkout')
    deny = tomllib.loads((ROOT / 'deny.toml').read_text())
    ignored = {entry['id'] if isinstance(entry, dict) else entry for entry in deny.get('advisories', {}).get('ignore', [])}
    handled = {(e['id'], e['crate'], e['version']) for e in tomllib.loads((ROOT / 'vendor/advisories.toml').read_text())['handled']}
    failed = False
    crates = [(package, package['name'], package['version'], path) for package, path in vendored()]
    for package, name, version, path in crates:
        for advisory, title in advisories(db, name):
            meta = advisory['advisory']
            if meta.get('withdrawn') or meta['id'] in ignored or not affected(advisory.get('versions', {}), version):
                continue
            # The same report under its GitHub name.
            if any((alias, name, version) in handled for alias in meta.get('aliases', [])):
                continue
            kind = meta.get('informational')
            level = 'warning' if kind in WARN_ONLY else 'error'
            failed |= level == 'error'
            print(f'{level}: {name} {version} ({path}): {meta["id"]} {title}')
            print(f'    {meta.get("url") or "https://rustsec.org/advisories/" + meta["id"]}')
            patched = advisory.get('versions', {}).get('patched')
            print(f'    patched: {", ".join(patched) if patched else "no fixed release"}')
        for advisory, hit in upstream_advisories(package):
            if (advisory['ghsa_id'], name, version) in handled:
                continue
            failed = True
            print(f'error: {name} {version} ({path}): {advisory["ghsa_id"]} ({advisory["severity"]}) {advisory["summary"]}')
            print(f'    {advisory["html_url"]}')
            print(f'    patched: {hit.get("patched_versions") or "no fixed release"}')
        newer = newer_releases(name, version)
        if newer:
            print(f'note: {name} {version} ({path}): {newer[-1]} is out ({len(newer)} newer)')
    print(f'Checked {len(crates)} vendored crates: {", ".join(f"{n} {v}" for _, n, v, _ in crates)}.')
    sys.exit(1 if failed else 0)


if __name__ == '__main__':
    main()
