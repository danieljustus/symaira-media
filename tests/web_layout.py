"""Run with Python Playwright/WebKit: web_layout.py BINARY LIBRARY [--baseline].

Use a disposable tests/apple/make_library.py library, never a personal server.
--baseline records the same geometry without requiring the new layout.
"""
import json
from pathlib import Path
import socket
import sys
import tempfile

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


def measure(page, base, mode, baseline):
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
                assert len(set(info['links'])) == 5
                assert info['cards'][0][1] <= h
                assert page.locator('form[data-api$="/logout"]').count() == 1
                if mode == 'advanced':
                    assert info['nav'] == 11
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
            server.prepare(api, str(Path(library).resolve()))
            context = browser.new_context(locale=lang, reduced_motion='reduce')
            context.route('**/*', lambda r: r.continue_() if r.request.url.startswith(base + '/') else r.abort())
            name, value = api.cookie.split('=', 1)
            context.add_cookies([dict(name=name, value=value, url=base)])
            page = context.new_page()
            page.set_default_timeout(6000)
            for mode in ('simple', 'advanced'):
                if mode == 'advanced':
                    assert api.call('PATCH', '/api/v1/me', {'advanced_ui': True})[0] == 204
                measure(page, base, mode, baseline)
            context.close()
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
