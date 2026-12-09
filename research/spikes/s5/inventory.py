"""Spike S5: inventory of age-rating properties on the S7 titles and their values.

Step 1 (`discover`): every item-valued property on the sample entities whose label looks like
a rating, with coverage per group. Step 2 (`values`): all values of the chosen properties in
Wikidata as a whole, with labels and P2899 (minimum age) including qualifiers. Output and
cache live outside the repo; reruns use the cache.
"""
import collections
import json
import re
import sys
import time
import urllib.error

from fsk_probe import OUT, ROOT, STATS
from fsk_probe import fetch as fetch_once


def fetch(endpoint, params, gap):
    """fetch_once with backoff on HTTP 429 (the query service limits bursts)."""
    for attempt in range(6):
        try:
            return fetch_once(endpoint, params, gap)
        except urllib.error.HTTPError as err:
            if err.code != 429 or attempt == 5:
                raise
            time.sleep(int(err.headers.get('Retry-After') or 30) + 1)

WD = 'https://www.wikidata.org/w/api.php'
SPARQL = 'https://query.wikidata.org/sparql'
LOOKS_LIKE_RATING = re.compile(r'rating|classification|certificat|FSK|Freigabe|age', re.I)


def entities(ids, props='claims'):
    out = {}
    ordered = sorted(ids)
    for start in range(0, len(ordered), 50):
        d = fetch(WD, {'action': 'wbgetentities', 'ids': '|'.join(ordered[start:start + 50]),
                       'props': props, 'languages': 'en|de', 'format': 'json'}, 0.1)
        out.update(d['entities'])
    return out


def sample_groups():
    """(group, title id, qid or None) for every distinct S7 reference title."""
    sample = json.loads((ROOT / 's7/out/sample.json').read_bytes())
    maze = sorted({int(i) for row in sample if row['media'] == 'series' for i in row['truth']})
    query = 'SELECT ?item ?maze WHERE { VALUES ?maze { ' + ' '.join('"%s"' % x for x in maze) + ' } ?item wdt:P8600 ?maze. }'
    data = fetch(SPARQL, {'query': query, 'format': 'json'}, 1.0)
    matches = collections.defaultdict(set)
    for row in data['results']['bindings']:
        matches[int(row['maze']['value'])].add(row['item']['value'].rsplit('/', 1)[-1])
    rows = set()
    for row in sample:
        group = ('private' if row['set'].startswith('daniel') else 'public') + '/' + row['media']
        for ident in row['truth']:
            if row['media'] == 'movie':
                rows.add((group, str(ident), str(ident)))
            else:
                found = matches[int(ident)]
                rows.add((group, str(ident), next(iter(found)) if len(found) == 1 else None))
    return sorted(rows, key=lambda r: (r[0], r[1]))


def label(entity, lang='en'):
    return entity.get('labels', {}).get(lang, {}).get('value')


def values_of(claims):
    return {c['mainsnak'].get('datavalue', {}).get('value', {}).get('id')
            for c in claims if c.get('rank') != 'deprecated'} - {None}


def discover():
    rows = sample_groups()
    ents = entities({q for _, _, q in rows if q})
    used = collections.Counter()
    for e in ents.values():
        for prop, claims in e.get('claims', {}).items():
            if any(c['mainsnak'].get('datatype') == 'wikibase-item' for c in claims):
                used[prop] += 1
    props = entities(set(used), props='labels|descriptions')
    candidates = sorted(p for p in used if LOOKS_LIKE_RATING.search(label(props[p]) or ''))
    totals = collections.Counter(g for g, _, _ in rows)
    coverage = {}
    for p in candidates:
        per = collections.Counter(g for g, _, q in rows if q and values_of(ents[q].get('claims', {}).get(p, [])))
        coverage[p] = {'label': label(props[p]), 'groups': {g: '%d/%d' % (per[g], totals[g]) for g in sorted(totals)}}
    out = {'groups': dict(totals), 'resolved': {g: sum(1 for gg, _, q in rows if gg == g and q) for g in sorted(totals)},
           'candidates': coverage, 'http': STATS}
    (OUT / 'inventory-discover.json').write_text(json.dumps(out, ensure_ascii=False, indent=2) + '\n')
    print(json.dumps(out, ensure_ascii=False, indent=2))


def values(props):
    out = {}
    for p in props:
        query = ('SELECT ?v (COUNT(?x) AS ?n) WHERE { ?x p:%s ?s. ?s ps:%s ?v. '
                 'FILTER NOT EXISTS { ?s wikibase:rank wikibase:DeprecatedRank } } GROUP BY ?v ORDER BY DESC(?n)') % (p, p)
        data = fetch(SPARQL, {'query': query, 'format': 'json'}, 1.0)
        counts = {r['v']['value'].rsplit('/', 1)[-1]: int(r['n']['value']) for r in data['results']['bindings']}
        # Unknown values ("somevalue") come back as blank-node URIs, not items.
        counts = {k: v for k, v in counts.items() if re.fullmatch(r'Q\d+', k)}
        ents = entities(set(counts), props='labels|claims')
        rows = []
        for qid, n in counts.items():
            e = ents.get(qid, {})
            ages = []
            for c in e.get('claims', {}).get('P2899', []):
                amount = c['mainsnak'].get('datavalue', {}).get('value', {}).get('amount')
                quals = {k: [q.get('datavalue', {}).get('value') for q in v] for k, v in c.get('qualifiers', {}).items()}
                ages.append({'age': amount, 'rank': c.get('rank'), 'qualifiers': quals})
            rows.append({'qid': qid, 'uses': n, 'en': label(e), 'de': label(e, 'de'), 'P2899': ages})
        out[p] = rows
    (OUT / 'inventory-values.json').write_text(json.dumps(out, ensure_ascii=False, indent=2) + '\n')
    for p, rows in out.items():
        print('==', p, sum(r['uses'] for r in rows), 'uses,', len(rows), 'values')
        for r in rows:
            print('  %-11s %6d  %-28s %-28s %s' % (r['qid'], r['uses'], (r['en'] or '')[:28], (r['de'] or '')[:28],
                  [(a['age'], a['rank'], sorted(a['qualifiers'])) for a in r['P2899']]))
    print(STATS)


if __name__ == '__main__':
    if sys.argv[1] == 'discover':
        discover()
    else:
        values(sys.argv[2:])
