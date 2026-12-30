"""Run with Python Playwright/WebKit: web_layout.py BINARY LIBRARY [--baseline].

Use a disposable tests/apple/make_library.py library, never a personal server.
--baseline records the same geometry without requiring the new layout.
The test works on a copy of the library. WEB_LAYOUT_SHOTS=DIR also saves screenshots there.
"""
import json
import os
from pathlib import Path
import shutil
import socket
import sys
import tempfile
import time

from playwright.sync_api import sync_playwright

sys.path.insert(0, str(Path(__file__).resolve().parent / "apple"))
import server


GEOMETRY = """() => {
    const cards = [...document.querySelectorAll('.grid a.title-card')];
    const rect = x => x.getBoundingClientRect();
    return {width: document.documentElement.scrollWidth, height: document.documentElement.scrollHeight,
        controls: [...document.querySelectorAll('main input, main select, main button')].filter(x => x.getClientRects().length).length,
        cards: cards.map(c => [rect(c).top, rect(c).bottom, rect(c.querySelector('.card-title')).top].map(Math.round)),
        links: cards.map(x => x.pathname), nav: document.querySelectorAll('.sidebar nav a').length};
}"""


# Open filters; without a search text Discover asks no outside source.
FILTERED = ['/discover?kind=book&sort=newest&year_from=1990&year_to=1999&language=en&match=author&status=new',
            '/?q=e&sort=newest&year_from=1990&year_to=2030']


PHONES = [(320, 640), (390, 844)]
EMPTY = {'de': ('Keine Treffer', 'Kein Treffer mit diesen Filtern'), 'en': ('No results', 'No hits with these filters')}
UNMATCHED = {'de': 'Einige Dateien wurden nicht erkannt.', 'en': 'Some files were not recognised.'}


def shot(page, name):
    if folder := os.environ.get('WEB_LAYOUT_SHOTS'):
        Path(folder).mkdir(parents=True, exist_ok=True)
        page.screenshot(path=str(Path(folder) / f'{name}.png'))


def no_overflow(page, what):
    extra = page.evaluate('document.documentElement.scrollWidth - document.documentElement.clientWidth')
    assert extra == 0, (what, page.viewport_size, extra)


def focus_ring(page, what):
    info = page.evaluate("""() => { const e = document.activeElement, s = getComputedStyle(e), r = e.getBoundingClientRect();
        return {shown: e.matches(':focus-visible'), style: s.outlineStyle, width: parseFloat(s.outlineWidth),
            color: s.outlineColor, box: [r.left, r.top, r.right, r.bottom],
            view: [document.documentElement.clientWidth, innerHeight]}; }""")
    assert info['shown'] and info['style'] != 'none' and info['width'] >= 2, (what, info)
    assert info['color'] not in ('transparent', 'rgba(0, 0, 0, 0)'), (what, info)
    left, top, right, bottom = info['box']
    assert left >= 0 and top >= 0 and right <= info['view'][0] and bottom <= info['view'][1], (what, info)


def tab_to(page, target):
    # macOS WebKit includes links and buttons in Option-Tab navigation.
    for _ in range(80):
        page.keyboard.press('Alt+Tab')
        if target.evaluate('x => x === document.activeElement'):
            focus_ring(page, str(target))
            return
    raise AssertionError(f'not reachable with the keyboard: {target}')


def phone_menu(page, base, mode, lang, size, touch):
    """Expand the collapsed navigation, go to Discover and come back, by keyboard or by touch."""
    name = f"{'touch' if touch else 'keyboard'}-{lang}-{mode}-{size[0]}"
    page.set_viewport_size(dict(width=size[0], height=size[1]))
    page.goto(base + '/')
    menu = page.locator('details.navigation')
    summary = menu.locator('summary')
    links = menu.locator('nav a')

    def activate(target):
        if touch:
            target.tap()
        else:
            tab_to(page, target)
            page.keyboard.press('Enter')

    for href, path in [('/discover', '/discover'), ('/', '/')]:
        assert not menu.evaluate('x => x.open') and not links.first.is_visible(), (name, href)
        assert summary.bounding_box()['height'] >= 24, name
        activate(summary)
        links.first.wait_for()
        assert links.count() == (11 if mode == 'advanced' else 6), (name, links.count())
        assert all(links.nth(i).is_visible() and links.nth(i).bounding_box()['height'] >= 44 for i in range(links.count())), name
        no_overflow(page, name)
        link = menu.locator(f'nav a[href="{href}"]')
        if not touch:
            tab_to(page, link)
        shot(page, f'{name}-open-{"away" if path != "/" else "back"}')
        if touch:
            link.tap()
        else:
            page.keyboard.press('Enter')
        page.wait_for_url(base + path)
        page.wait_for_load_state()
        current = menu.locator('nav a[aria-current="page"]')
        assert current.get_attribute('href') == href, name
        no_overflow(page, name)
    # Closed again with the same control, and sign-out stays within reach.
    activate(summary)
    links.first.wait_for()
    if touch:
        summary.tap()
    else:
        page.keyboard.press('Space')
    links.first.wait_for(state='hidden')
    logout = page.locator('form[data-api$="/logout"] button')
    assert logout.is_visible(), name
    if not touch:
        tab_to(page, logout)
        shot(page, f'{name}-sign-out')


def artwork_link(page, base, mode, lang, size, touch):
    name = f"artwork-{'touch' if touch else 'keyboard'}-{lang}-{mode}-{size[0]}"
    page.set_viewport_size(dict(width=size[0], height=size[1]))
    page.goto(base + '/')
    link = page.locator('p.artwork-hint a[href="/manage/services#tmdb"]')
    assert link.is_visible() and link.inner_text().strip(), name
    assert link.evaluate("""x => { const r = x.getBoundingClientRect();
        return !x.closest('details') && document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2) === x; }"""), name
    if touch:
        link.tap()
    else:
        tab_to(page, link)
        shot(page, f'{name}-focus')
        page.keyboard.press('Enter')
    page.wait_for_url(base + '/manage/services#tmdb')
    page.locator('input[name=tmdb_api_key]').wait_for()
    no_overflow(page, name)
    shot(page, f'{name}-target')


def no_results(page, base, mode, lang, size, touch):
    page.set_viewport_size(dict(width=size[0], height=size[1]))
    for n, query in enumerate(['/?q=NoSuchTestTitle', '/?q=NoSuchTestTitle&year_from=1990']):
        name = f"empty{n}-{'touch' if touch else 'keyboard'}-{lang}-{mode}-{size[0]}"
        page.goto(base + query)
        empty = page.locator('main .card.empty')
        assert empty.locator('h2').inner_text() == EMPTY[lang][n], (name, empty.locator('h2').inner_text())
        assert empty.is_visible() and page.locator('.grid a.title-card').count() == 0, name
        assert page.locator('.search input[type=search]').first.input_value() == 'NoSuchTestTitle', name
        no_overflow(page, name)
        shot(page, name)
        way_back = empty.locator('a.btn')
        if touch:
            way_back.tap()
        else:
            tab_to(page, way_back)
            shot(page, f'{name}-focus')
            page.keyboard.press('Enter')
        page.wait_for_url(lambda url: 'year_from' not in url if n else url == base + '/')
        if not n:
            assert page.locator('.grid a.title-card').count() >= 5, name


def urgent_warnings(page, base, mode, lang):
    """A warning is never only inside collapsed content, however far it pushes the media down."""
    for size in [*PHONES, (1440, 900)]:
        name = f'warning-{lang}-{mode}-{size[0]}'
        page.set_viewport_size(dict(width=size[0], height=size[1]))
        page.goto(base + '/')
        notice = page.locator('main p.notice:not(.artwork-hint):not(.tone-info)')
        assert notice.is_visible() and UNMATCHED[lang] in notice.inner_text(), name
        assert notice.locator('a[href="/manage/libraries#unmatched"]').is_visible(), name
        assert notice.evaluate("x => !x.closest('details')"), name
        assert page.locator('p.artwork-hint a').is_visible(), name
        if size[0] < 821:
            assert not page.locator('details.navigation').evaluate('x => x.open'), name
        no_overflow(page, name)
        shot(page, name)
        # The "needs a look" mark of the services (failing server, full drive) as well.
        marks = page.locator('.sidebar .nav-dot')
        assert sum(marks.nth(i).is_visible() for i in range(marks.count())) == 1, (name, 'services mark hidden')
        if size[0] < 821:
            summary = page.locator('details.navigation > summary')
            summary.press('Enter')
            assert sum(marks.nth(i).is_visible() for i in range(marks.count())) == 1, (name, 'open menu')
            no_overflow(page, name)


PROPOSALS = {'de': ('Der Vorschlag wurde ausgeführt.', 'Der Vorschlag wurde abgelehnt.', 'Keine offenen Vorschläge.'),
             'en': ('The proposal was carried out.', 'The proposal was rejected.', 'No open proposals.')}


def proposals(api, page, finger, base, lang):
    """Proposals (#80): the hint leads there, approving asks first, both decisions say how they went."""
    films = [t['id'] for t in api.call('GET', '/api/v1/titles')[1]['titles'] if t['kind'] == 'movie'][:2]
    ids = []
    for title in films:
        status, out = api.call('POST', '/api/v1/commands', {
            'kind': 'remove', 'title_id': title, 'scope': 'files', 'reason': 'Layout check ' + 'x' * 120})
        assert status == 201, out
        ids.append(out['command']['id'])
    done, rejected, none = PROPOSALS[lang]
    sent = []
    page.on('request', lambda r: r.method != 'GET' and sent.append(r.url))
    for size in [*PHONES, (1440, 900)]:
        page.set_viewport_size(dict(width=size[0], height=size[1]))
        for scheme in ('light', 'dark'):
            page.emulate_media(color_scheme=scheme)
            page.goto(base + '/manage/proposals')
            assert page.locator('section[data-proposal]').count() == 2
            no_overflow(page, f'proposals-{lang}-{scheme}')
            shot(page, f'proposals-{lang}-{scheme}-{size[0]}')
    page.emulate_media(color_scheme='light')

    page.set_viewport_size(dict(width=390, height=844))
    page.goto(base + '/')
    link = page.locator('#open-proposals-notice a')
    assert link.is_visible()
    tab_to(page, link)
    page.keyboard.press('Enter')
    page.wait_for_url(base + '/manage/proposals')

    approve = page.locator(f'form[data-api="/api/v1/commands/{ids[0]}/approve"] button')
    dialog = page.locator('#confirm-dialog')
    tab_to(page, approve)
    page.keyboard.press('Enter')
    dialog.wait_for()
    page.keyboard.press('Escape')
    dialog.wait_for(state='hidden')
    assert not sent, sent
    approve.press('Enter')
    tab_to(page, dialog.locator('[value=confirm]'))
    page.keyboard.press('Enter')
    page.wait_for_url(base + f'/manage/proposals?decided={ids[0]}')
    assert page.locator('#outcome').inner_text().strip() == done
    assert len(sent) == 1, sent

    finger.goto(base + '/manage/proposals')
    finger.locator(f'form[data-api="/api/v1/commands/{ids[1]}/reject"] button').tap()
    finger.wait_for_url(base + f'/manage/proposals?decided={ids[1]}')
    assert finger.locator('#outcome').inner_text().strip() == rejected
    assert none in finger.locator('main').inner_text()
    no_overflow(finger, 'proposals decided')


def measure(page, base, mode, baseline, titles):
    for w, h in [(320, 640), (390, 844), (1440, 900)]:
        page.set_viewport_size(dict(width=w, height=h))
        for path in ['/', '/discover', *FILTERED, '/manage/server', '/manage/libraries', '/manage/acquisition']:
            response = page.goto(base + path)
            assert response.ok, (path, response.status)
            if path == '/manage/server':
                page.locator('dl.facts dd').first.evaluate("x => x.textContent = 'x'.repeat(160)")
            info = page.evaluate(GEOMETRY)
            print(json.dumps(dict(mode=mode, viewport=w, path=path, lang=page.locator('html').get_attribute('lang'), **info)), flush=True)
            if baseline:
                continue
            assert info['width'] <= w, (path, w, info['width'])
            if path in FILTERED:
                assert page.locator('.search-options select[name=sort]').is_visible(), path
                assert page.locator('.search-options input[name=year_from]').is_visible(), path
            if path == '/':
                assert sorted(info['links']) == titles
                assert info['cards'][0][1] <= h
                assert page.locator('form[data-api$="/logout"]').count() == 1
                if mode == 'advanced':
                    assert info['nav'] == 11
                if w > 820:
                    assert page.locator('.sidebar nav a').first.is_visible()
                    assert not page.locator('details.navigation > summary').is_visible()
                if w < 821:
                    summary = page.locator('details.navigation > summary')
                    summary.press('Enter')
                    assert page.locator('.sidebar nav a').first.is_visible()
                    summary.press('Space')
                field = page.locator('.search input[type=search]').first
                field.fill('NoSuchTestTitle')
                # macOS WebKit includes buttons in Option-Tab navigation.
                field.press('Alt+Tab')
                assert page.locator('.search button:focus').count() == 1
                page.keyboard.press('Enter')
                page.wait_for_url('**/*q=NoSuchTestTitle*')
                assert page.locator('.grid a.title-card').count() == 0
            if path == '/manage/libraries':
                assert page.locator('form[data-api$="/scan"] button').first.is_visible()
                if page.locator('#unmatched').count():
                    page.evaluate("location.hash = 'unmatched'")
                    page.wait_for_selector('#unmatched[open] > summary:focus')
            if path == '/manage/acquisition' and page.locator('#add-indexer').count():
                page.evaluate("location.hash = 'add-indexer'")
                page.wait_for_selector('#add-indexer[open] > summary:focus')


def add_warnings(api, library):
    """A file nothing matches and a news server nobody answers at."""
    film = next((library / 'Filme').rglob('*.mp4'))
    unknown = library / 'Filme' / 'Qqzx Vvkj' / 'qqzx vvkj.mp4'
    unknown.parent.mkdir()
    shutil.copyfile(film, unknown)
    for lib in api.call('GET', '/api/v1/libraries')[1]['libraries']:
        if lib['path'] == str(library / 'Filme'):
            assert api.call('POST', f"/api/v1/libraries/{lib['id']}/scan")[0] in (200, 202)
            break
    else:
        raise AssertionError('test library missing')
    with socket.socket() as closed:
        closed.bind(('127.0.0.1', 0))
        status, out = api.call('POST', '/api/v1/usenet-servers', {
            'name': 'Unreachable', 'host': '127.0.0.1', 'port': closed.getsockname()[1], 'tls': False, 'connections': 1})
        assert status == 201, out
        api.call('POST', f"/api/v1/usenet-servers/{out['usenet_server']['id']}/test")
    for _ in range(120):
        services = api.call('GET', '/api/v1/services')[1]['services']
        lib = api.call('GET', '/api/v1/libraries')[1]['libraries']
        if (any(s['id'].startswith('news:') and s['attention'] for s in services)
                and not any(x['scanning'] or x['matching'] for x in lib)):
            return
        time.sleep(0.5)
    raise AssertionError('no warning state')


def run(browser, binary, library, data, lang, baseline):
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        port = sock.getsockname()[1]
    base = f'http://127.0.0.1:{port}'
    with open(Path(data) / 'server.log', 'w') as log:
        proc = server.start(binary, data, port, log)
        try:
            api = server.Api(base)
            server.OWNER['language'] = lang
            copy = Path(data).resolve() / 'library'
            shutil.copytree(library, copy)
            server.prepare(api, str(copy))

            def known():
                return sorted(f"/titles/{t['id']}" for t in api.call('GET', '/api/v1/titles')[1]['titles'])

            # The server is ready with five titles; a larger library is still being matched then.
            titles = []
            for _ in range(60):
                before, titles = titles, known()
                if titles == before:
                    break
                time.sleep(3)
            else:
                raise SystemExit('the library is still being matched')
            assert len(titles) >= 5, titles

            def signed_in(**options):
                context = browser.new_context(locale=lang, reduced_motion='reduce', **options)
                context.route('**/*', lambda r: r.continue_() if r.request.url.startswith(base + '/') else r.abort())
                name, value = api.cookie.split('=', 1)
                context.add_cookies([dict(name=name, value=value, url=base)])
                page = context.new_page()
                page.set_default_timeout(6000)
                return page

            page = signed_in()
            finger = signed_in(has_touch=True, is_mobile=True, viewport=dict(width=390, height=844))
            for mode in ('simple', 'advanced'):
                assert api.call('PATCH', '/api/v1/me', {'advanced_ui': mode == 'advanced'})[0] == 204
                measure(page, base, mode, baseline, titles)
                if baseline:
                    continue
                for size in PHONES:
                    for device, touch in [(page, False), (finger, True)]:
                        phone_menu(device, base, mode, lang, size, touch)
                        artwork_link(device, base, mode, lang, size, touch)
                        no_results(device, base, mode, lang, size, touch)
                print(json.dumps(dict(mode=mode, lang=lang, passed='keyboard, touch, artwork link, no results')), flush=True)
            if not baseline:
                add_warnings(api, copy)
                for mode in ('simple', 'advanced'):
                    assert api.call('PATCH', '/api/v1/me', {'advanced_ui': mode == 'advanced'})[0] == 204
                    urgent_warnings(page, base, mode, lang)
                    print(json.dumps(dict(mode=mode, lang=lang, passed='urgent warnings')), flush=True)
                proposals(api, page, finger, base, lang)
                print(json.dumps(dict(lang=lang, passed='proposals')), flush=True)
            page.context.close()
            finger.context.close()
        finally:
            proc.terminate()
            proc.wait(10)


if __name__ == '__main__':
    with sync_playwright() as pw:
        browser = pw.webkit.launch()
        for lang in ['de', 'en']:
            with tempfile.TemporaryDirectory() as data:
                run(browser, sys.argv[1], sys.argv[2], data, lang, '--baseline' in sys.argv)
        browser.close()
