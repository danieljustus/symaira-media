"""Spike S5: builds ratings.json (rating value -> minimum age per system) from the inventory.

Rules, applied in this order (README, "Zuordnungsregeln"):
1. CURATED tables for the systems checked value by value against their published scheme.
2. Otherwise P2899 (minimum age) of the value item: preferred statements if any, else normal
   ones, deprecated ignored; several ages -> the highest (conservative).
3. Values without an age that forbid or restrict a film (EXCLUDED_AS_18 not matched, label
   says prohibited, refused, objectionable, restricted, X, RC, category II A/B/III in Hong
   Kong) get the age of the next stricter value of the system, at the top 18.
4. Everything else (supplemental warnings, approvals, items that are not ratings) is left out;
   a title with only such a value counts as unrated and stays hidden in kids profiles.
A system is reliable when it has a national authority, at least MIN_USES uses in Wikidata
and every value with at least 1 % of its uses maps to an age.
"""
import json
import re

from fsk_probe import OUT
from inventory import SPARQL, entities, fetch

MIN_USES = 100
REPO = __import__('pathlib').Path(__file__).resolve().parent

# Advisory grades without an own age get the next stricter explicit age (rule 1 and 3).
CURATED = {
    'P1981': {'Q20644794': 0, 'Q20644795': 6, 'Q20644796': 12, 'Q20644797': 16, 'Q20644798': 18},
    'P3650': {'Q28732981': 0, 'Q28732982': 6, 'Q28732983': 8, 'Q28732984': 10, 'Q28732985': 12,
              'Q28732986': 14, 'Q28732987': 16},
    'P2758': {'Q23817729': 0, 'Q23817740': 12, 'Q23817741': 16, 'Q23817742': 18, 'Q23837002': 18,
              'Q23926014': 18, 'Q23925995': 18},
    'P2684': {'Q23649980': 0, 'Q23649981': 6, 'Q23649982': 9, 'Q23649983': 12, 'Q83154238': 14,
              'Q23649984': 16, 'Q83154241': 18},
    'P1657': {'Q18665330': 0, 'Q18665334': 13, 'Q29841078': 13, 'Q29841070': 13, 'Q50321114': 13,
              'Q18665339': 13, 'Q18665344': 17, 'Q18665349': 18, 'Q47274658': 18},
    'P2629': {'Q117744832': 0, 'Q23301853': 4, 'Q23301854': 8, 'Q23301855': 12, 'Q23301856': 12,
              'Q47542319': 14, 'Q87129104': 14, 'Q4550895': 15, 'Q134777959': 15, 'Q47542338': 16,
              'Q4557532': 18, 'Q7274429': 18, 'Q47542339': 18, 'Q104657801': 18},
    'P3306': {'Q27253939': 0, 'Q27253940': 7, 'Q27253945': 13, 'Q27253947': 16, 'Q27253952': 18,
              'Q27253956': 18},
    'P5970': {'Q56887384': 0, 'Q56887459': 7, 'Q56887490': 11, 'Q80654859': 12, 'Q56887761': 15,
              'Q80655145': 16, 'Q80656032': 16},
    'P7573': {'Q74434523': 0, 'Q74434548': 0, 'Q74434526': 8, 'Q74434556': 8, 'Q74434531': 12,
              'Q74434561': 12, 'Q74434535': 15, 'Q74434564': 15, 'Q74434540': 16, 'Q74434545': 18,
              'Q74434569': 18},
}
# Fixes to rule 2 where P2899 contradicts the label: Brazilian "L" (livre) is all ages; the
# advisory PG grades in Singapore and Canada (CHVRS) get the next stricter explicit age.
OVERRIDES = {('P3216', 'Q26678731'): 0, ('P5201', 'Q52382294'): 13, ('P6657', 'Q62383683'): 14}
# Not a national authority, or values are another system's items.
NOT_NATIONAL = {'P8652': 'Netflix-eigene Einstufung, keine Behörde',
                'P11611': 'verwendet die dänischen Medierådet-Werte'}
# Wikidata's country is missing, a constituent country without ISO code (Q55), or several.
COUNTRY = {'P2684': 'NL', 'P2637': 'RU', 'P13773': 'ID', 'P8874': 'HK'}
# Supplemental markers that come on top of an age rating; leaving them out loses nothing.
SUPPLEMENTAL = {'Q23817739', 'Q27253957', 'Q27253960'}
RESTRICTIVE = re.compile(r'prohibit|refus|reject|objectionable|(?<!un)restricted|^X\b|^RC$|^Category II|^I\.C\.$|^XX$', re.I)


def age_from_p2899(row):
    statements = row['P2899']
    preferred = [s for s in statements if s['rank'] == 'preferred']
    ages = [int(s['age']) for s in (preferred or [s for s in statements if s['rank'] == 'normal']) if s['age']]
    return max(ages) if ages else None


def main():
    values = json.loads((OUT / 'inventory-values.json').read_text())
    discover = json.loads((OUT / 'inventory-discover.json').read_text())['candidates']
    props = entities(set(values), props='labels|claims')
    country_items = {c['mainsnak']['datavalue']['value']['id']
                     for p in props.values() for c in p['claims'].get('P17', [])}
    # Country items are large; ask only for their ISO code.
    query = 'SELECT ?c ?cc WHERE { VALUES ?c { %s } ?c wdt:P297 ?cc }' % ' '.join('wd:' + c for c in sorted(country_items))
    iso = {r['c']['value'].rsplit('/', 1)[-1]: r['cc']['value']
           for r in fetch(SPARQL, {'query': query, 'format': 'json'}, 1.0)['results']['bindings']}
    systems = []
    for pid, rows in values.items():
        prop = props[pid]
        country_ids = [c['mainsnak']['datavalue']['value']['id'] for c in prop['claims'].get('P17', [])]
        codes = [COUNTRY[pid]] if pid in COUNTRY else [iso[c] for c in country_ids if c in iso]
        mapped, unmapped = [], []
        for r in rows:
            label = r['en'] or r['de'] or r['qid']
            if pid in CURATED:
                age = CURATED[pid].get(r['qid'])
            else:
                age = OVERRIDES.get((pid, r['qid']), age_from_p2899(r))
                if age is None and RESTRICTIVE.search(label):
                    age = 18
            if age is None:
                unmapped.append({'qid': r['qid'], 'label': label, 'uses': r['uses']})
            else:
                mapped.append({'qid': r['qid'], 'label': label, 'min_age': age, 'uses': r['uses']})
        total = sum(r['uses'] for r in rows)
        gaps = [u for u in unmapped if u['uses'] >= total / 100 and u['qid'] not in SUPPLEMENTAL]
        reasons = []
        if pid in NOT_NATIONAL:
            reasons.append(NOT_NATIONAL[pid])
        if len(codes) != 1:
            reasons.append('kein eindeutiges Land')
        if total < MIN_USES:
            reasons.append('weniger als %d Verwendungen' % MIN_USES)
        if gaps:
            reasons.append('Werte ohne Alter: ' + ', '.join(g['label'] for g in gaps))
        systems.append({
            'id': re.sub(r'[^a-z0-9]+', '-', (prop['labels'].get('en', {}).get('value') or pid).lower()).strip('-'),
            'name': prop['labels'].get('en', {}).get('value'),
            'country': codes[0] if len(codes) == 1 else None,
            'property': pid,
            'reliable': not reasons,
            'source': 'curated' if pid in CURATED else 'wikidata-P2899',
            'not_reliable_because': reasons,
            'uses': total,
            'values': sorted(({k: v for k, v in m.items() if k != 'uses'} for m in mapped), key=lambda v: (v['min_age'], v['qid'])),
            'left_out': unmapped,
        })
    systems.sort(key=lambda s: (s['country'] or 'ZZ', s['property']))
    out = {'schema_version': 1, 'source': 'Wikidata, spike S5 2026-11-09 (research/spikes/s5)', 'systems': systems}
    (REPO / 'ratings.json').write_text(json.dumps(out, ensure_ascii=False, indent=1) + '\n')
    for s in systems:
        print('%-3s %-7s %-26s %-5s %6d %s %s' % (s['country'], s['property'], s['name'][:26], s['reliable'], s['uses'],
              discover.get(s['property'], {}).get('groups'), '; '.join(s['not_reliable_because'])))


if __name__ == '__main__':
    main()
