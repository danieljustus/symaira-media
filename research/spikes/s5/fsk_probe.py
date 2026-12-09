"""Partial S5 probe: FSK coverage of S7 titles; output is not a rating map."""
import collections
import hashlib
import json
import os
import pathlib
import time
import urllib.parse
import urllib.request

# Raw output next to the repo (D55): <Repos>/_planning/symaira-media/research/spikes.
ROOT = pathlib.Path(__file__).resolve().parents[4] / '_planning/symaira-media/research/spikes'
OUT = pathlib.Path(os.environ.get('S5_OUT', str(ROOT / 's5/out')))
UA = 'symaira-media-spike-s5/0.1 (research, read-only; 88160656+danieljustus@users.noreply.github.com)'
STATS = {'requests': 0, 'cache_hits': 0}
LAST = {}


def fetch(endpoint, params, gap):
    url = endpoint + '?' + urllib.parse.urlencode(params)
    path = OUT / 'cache' / (hashlib.sha256(url.encode()).hexdigest() + '.json')
    if path.exists():
        STATS['cache_hits'] += 1
        return json.loads(path.read_bytes())
    wait = LAST.get(endpoint, 0) + gap - time.monotonic()
    if wait > 0:
        time.sleep(wait)
    LAST[endpoint] = time.monotonic()
    STATS['requests'] += 1
    request = urllib.request.Request(url, headers={'User-Agent': UA, 'Accept': 'application/json'})
    with urllib.request.urlopen(request, timeout=90) as response:
        raw = response.read()
    data = json.loads(raw)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(raw)
    return data


def main():
    sample = json.loads((ROOT / 's7/out/sample.json').read_bytes())
    maze = sorted({int(i) for row in sample if row['media'] == 'series' for i in row['truth']})
    query = 'SELECT ?item ?maze WHERE { VALUES ?maze { ' + ' '.join('"%s"' % x for x in maze) + ' } ?item wdt:P8600 ?maze. }'
    data = fetch('https://query.wikidata.org/sparql', {'query': query, 'format': 'json'}, 1.0)
    matches = collections.defaultdict(set)
    for row in data['results']['bindings']:
        matches[int(row['maze']['value'])].add(row['item']['value'].rsplit('/', 1)[-1])
    ids = {q for row in sample if row['media'] == 'movie' for q in row['truth']}
    ids.update(q for values in matches.values() for q in values)
    entities = {}
    ordered = sorted(ids)
    for start in range(0, len(ordered), 50):
        d = fetch('https://www.wikidata.org/w/api.php', {'action': 'wbgetentities', 'ids': '|'.join(ordered[start:start + 50]), 'props': 'claims', 'format': 'json'}, 0.1)
        entities.update(d['entities'])
    groups = collections.defaultdict(set)
    missing = collections.Counter()
    ambiguous = collections.Counter()
    for row in sample:
        group = ('private' if row['set'].startswith('daniel') else 'public', row['media'])
        for ident in row['truth']:
            if row['media'] == 'movie':
                groups[group].add((str(ident), str(ident)))
            else:
                found = matches[int(ident)]
                if not found:
                    missing[group] += 1
                    groups[group].add((str(ident), None))
                elif len(found) > 1:
                    ambiguous[group] += 1
                    groups[group].add((str(ident), None))
                else:
                    groups[group].add((str(ident), next(iter(found))))
    ages = {'Q20644794': 0, 'Q20644795': 6, 'Q20644796': 12, 'Q20644797': 16, 'Q20644798': 18}
    results = {}
    for group, rows in sorted(groups.items()):
        counts = collections.Counter()
        for ident, qid in rows:
            claims = entities.get(qid, {}).get('claims', {}).get('P1981', [])
            values = {c['mainsnak'].get('datavalue', {}).get('value', {}).get('id') for c in claims if c.get('rank') != 'deprecated'}
            usable = {ages[v] for v in values if v in ages}
            counts['titles'] += 1
            counts['mapped_qid'] += qid is not None
            counts['usable'] += bool(usable)
            counts['multiple_ages'] += len(usable) > 1
        results['/'.join(group)] = dict(counts)
    output = {'scope': 'provisional FSK only; unresolved TVmaze identifiers count in denominator', 'groups': results, 'ambiguous_series_rows': {'/'.join(k): v for k, v in ambiguous.items()}, 'unmapped_series_rows': {'/'.join(k): v for k, v in missing.items()}, 'http': STATS}
    OUT.mkdir(parents=True, exist_ok=True)
    (OUT / 'fsk-probe.json').write_text(json.dumps(output, ensure_ascii=False, sort_keys=True, indent=2) + '\n')
    print(json.dumps(output, ensure_ascii=False, sort_keys=True, indent=2))


if __name__ == '__main__':
    main()
