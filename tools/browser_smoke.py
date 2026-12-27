"""Synthetic Firefox/WebDriver smoke test; no Node or Python packages needed.

devenv provides Python and geckodriver. Firefox must be available on PATH, or set
RECON_FIREFOX to its executable. The app and driver are stopped in finally blocks.
No financial files or default app database are read.
"""

import json
import os
from pathlib import Path
import shutil
import signal
import sqlite3
import subprocess
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.request import Request, urlopen

ROOT = Path(__file__).resolve().parent.parent
ELEMENT = "element-6066-11e4-a52e-4f735466cecf"
PASSWORD = "synthetic-browser-password"
# Set RECON_SMOKE_PORT to avoid a Recon instance already using 7310.
PORT = os.environ.get("RECON_SMOKE_PORT", "7310")
BASE = "http://127.0.0.1:" + PORT


def call(method, path, data=None):
    body = None if data is None else json.dumps(data).encode()
    request = Request("http://127.0.0.1:4444" + path, body, method=method)
    request.add_header("Content-Type", "application/json")
    with urlopen(request, timeout=30) as response:
        result = json.load(response)["value"]
    if isinstance(result, dict) and "error" in result:
        raise RuntimeError("WebDriver command failed: " + result["error"])
    return result


class FakeMonzoLogin(BaseHTTPRequestHandler):
    """Stands in for auth.monzo.com so Connect can be clicked without contacting Monzo."""

    def do_GET(self):
        body = b"<!doctype html><title>Fake Monzo login</title><h1>Fake Monzo login</h1>"
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


FAKE_MONZO = ThreadingHTTPServer(("127.0.0.1", 0), FakeMonzoLogin)
FAKE_MONZO_URL = "http://127.0.0.1:%d/" % FAKE_MONZO.server_address[1]
threading.Thread(target=FAKE_MONZO.serve_forever, daemon=True).start()


def start_app(directory):
    password_hash = Path(directory) / "password-hash"
    if not password_hash.exists():
        result = subprocess.run(
            [str(ROOT / "target/debug/recon"), "--hash-password"],
            input=PASSWORD, capture_output=True, text=True, check=True,
        )
        password_hash.write_text(result.stdout)
        password_hash.chmod(0o600)
    # A synthetic Monzo client, so the real ~/.config/recon/monzo.json is never read.
    monzo_client = Path(directory) / "monzo.json"
    if not monzo_client.exists():
        monzo_client.write_text(json.dumps({"client_id": "oauth2client_smoke", "client_secret": "synthetic"}))
        monzo_client.chmod(0o600)
    process = subprocess.Popen(
        [str(ROOT / "target/debug/recon"), "--data-dir", directory, "--listen", "127.0.0.1:" + PORT,
         "--password-hash-file", str(password_hash), "--monzo-client-file", str(monzo_client),
         "--monzo-auth-url", FAKE_MONZO_URL],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
    )
    for line in process.stdout:
        if line.startswith(BASE + "/login"):
            return process, line.strip()
    process.wait(timeout=5)
    raise RuntimeError("Recon failed to start: " + process.stderr.read())


def stop(process):
    if process and process.poll() is None:
        process.send_signal(signal.SIGTERM)
        try:
            process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait(timeout=5)


def run():
    browser = os.environ.get("RECON_FIREFOX") or shutil.which("firefox")
    if not browser:
        raise RuntimeError("Install Firefox or set RECON_FIREFOX to its executable.")
    driver = app = None
    session = None
    with tempfile.TemporaryDirectory(prefix="recon-browser-", dir="/tmp/opencode") as data:
        try:
            driver = subprocess.Popen(
                ["geckodriver", "--host", "127.0.0.1", "--port", "4444"],
                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
            )
            for line in driver.stdout:
                if "Listening on" in line:
                    break
            else:
                raise RuntimeError("WebDriver could not bind port 4444.")
            session = call("POST", "/session", {"capabilities": {"alwaysMatch": {
                "browserName": "firefox",
                "moz:firefoxOptions": {"binary": browser, "args": ["-headless"], "prefs": {
                    "datareporting.healthreport.uploadEnabled": False,
                    "toolkit.telemetry.enabled": False,
                    "browser.shell.checkDefaultBrowser": False,
                }},
            }}})["sessionId"]
            prefix = "/session/" + session

            def execute(script):
                return call("POST", prefix + "/execute/sync", {"script": script, "args": []})

            def execute_async(script):
                result = call("POST", prefix + "/execute/async", {
                    "script": "const done = arguments[0]; (async () => {" + script + "})().then(value => done({value}), error => done({error: String(error)}));",
                    "args": [],
                })
                assert "error" not in result, result
                return result.get("value")

            def wait(script):
                deadline = time.monotonic() + 15
                while time.monotonic() < deadline:
                    if execute(script):
                        return
                    time.sleep(0.1)
                # This test uses synthetic inputs only; diagnostic page text is safe.
                raise AssertionError("Browser condition timed out: " + script + "\n" + execute("return document.body.textContent"))

            def find(selector):
                return call("POST", prefix + "/element", {"using": "css selector", "value": selector})[ELEMENT]

            def click(selector):
                # Open disclosure controls just as a user would before clicking inside them.
                execute("let node = document.querySelector(" + json.dumps(selector) + "); while (node) { if (node.tagName === 'DETAILS') node.open = true; node = node.parentElement; } return true")
                call("POST", prefix + "/element/" + find(selector) + "/click", {})

            def navigate(url):
                call("POST", prefix + "/url", {"url": url})

            def sign_in(url):
                navigate(url)
                wait("return !!document.querySelector('input[name=password]')")
                call("POST", prefix + "/element/" + find("input[name=password]") + "/value", {"text": PASSWORD})
                click("button[type=submit]")
                wait("return !!document.querySelector('input[type=file]')")

            def import_file():
                field = find("input[type=file]")
                path = str(ROOT / "tests/fixtures/virgin-first.csv")
                call("POST", prefix + "/element/" + field + "/value", {"text": path})
                click("button[type=submit]")
                wait("return document.body.textContent.includes('Import complete')")

            app, url = start_app(data)
            navigate(url)
            wait("return !!navigator.serviceWorker.controller")

            def share_files(files_js):
                # Exercise the real service-worker navigation POST, as Android's
                # share target does, including multipart parsing and redirect.
                previous_url = execute("return location.href")
                execute("const form = document.createElement('form'); form.method = 'POST'; form.action = '/share-target'; form.enctype = 'multipart/form-data'; const field = document.createElement('input'); field.type = 'file'; field.name = 'file'; field.multiple = true; const transfer = new DataTransfer(); for (const file of " + files_js + ") transfer.items.add(file); field.files = transfer.files; form.append(field); document.body.append(form); form.submit(); return true")
                wait("return location.href !== " + json.dumps(previous_url) + " && location.pathname === '/share' && !!document.querySelector('#share-status') && !document.querySelector('#share-status').textContent.includes('Opening')")

            source = (ROOT / "tests/fixtures/virgin-first.csv").read_text()
            share_files("[new File([" + json.dumps(source) + "], 'transaction.csv', {type:'application/octet-stream'})]")
            wait("return !document.querySelector('#share-login').hidden")
            shared_url = execute("return location.href")
            assert execute("return document.querySelector('#share-filename').textContent") == "transaction.csv"
            call("POST", prefix + "/refresh", {})
            wait("return !document.querySelector('#share-login').hidden")
            click("#share-login")
            call("POST", prefix + "/element/" + find("input[name=password]") + "/value", {"text": PASSWORD})
            click("button[type=submit]")
            wait("return !!document.querySelector('#share-import') && !document.querySelector('#share-import').disabled")
            assert execute("return location.href") == shared_url
            # Session expires while the file-ready page is open; retain the file
            # through a fresh login and use the restarted server's CSRF token.
            stop(app)
            app, url = start_app(data)
            click("#share-import")
            wait("return !document.querySelector('#share-login').hidden")
            click("#share-login")
            call("POST", prefix + "/element/" + find("input[name=password]") + "/value", {"text": PASSWORD})
            click("button[type=submit]")
            wait("return !!document.querySelector('#share-import') && !document.querySelector('#share-import').disabled")
            click("#share-import")
            wait("return document.body.textContent.includes('Import complete')")
            navigate(BASE + "/share")
            wait("return document.querySelector('#share-status').textContent.includes('No shared files')")
            assert execute_async("return (await ReconShares.list()).length") == 0
            # Failed validation keeps bytes available for retry/discard, and names
            # are rendered as text rather than markup.
            share_files("[new File(['not a Virgin CSV'], '<img src=x onerror=alert(1)>.csv', {type:'text/plain'})]")
            wait("return !document.querySelector('#share-import').disabled")
            assert execute("return document.querySelector('#share-filename img') === null")
            click("#share-import")
            wait("return document.querySelector('#share-status').textContent.includes('14 original Virgin export columns')")
            assert execute_async("return (await ReconShares.list()).length") == 1
            # Another share is independent, including after reload.
            share_files("[new File(['second'], 'second.csv', {type:'text/csv'})]")
            wait("return document.querySelector('#share-filename').textContent === 'second.csv'")
            assert execute_async("return (await ReconShares.list()).length") == 2
            click("#share-discard")
            wait("return document.querySelector('#share-status').textContent.includes('Choose a shared file')")
            click("#share-list a")
            wait("return !document.querySelector('#shared-file').hidden")
            click("#share-discard")
            wait("return document.querySelector('#share-status').textContent.includes('No shared files')")
            share_files("[new File(['a'], 'a.csv'), new File(['b'], 'b.csv')]")
            assert execute("return document.querySelector('#share-status').textContent.includes('one non-empty CSV')")
            share_files("[new File([new Uint8Array(10 * 1024 * 1024 + 1)], 'large.csv')]")
            assert execute("return document.querySelector('#share-status').textContent.includes('10 MiB')")
            assert execute_async("return (await ReconShares.list()).length") == 0
            for _ in range(5):
                execute_async("return ReconShares.add(new File(['pending'], 'pending.csv'))")
            share_files("[new File(['sixth'], 'sixth.csv')]")
            assert execute("return document.querySelector('#share-status').textContent.includes('Five files')")
            assert execute_async("return (await ReconShares.list()).length") == 5
            # Expired pending files are pruned on the next access.
            execute_async("await new Promise((resolve, reject) => { const req = indexedDB.open('recon-shares', 1); req.onsuccess = () => { const db = req.result; const tx = db.transaction('files', 'readwrite'); const store = tx.objectStore('files'); const cursor = store.openCursor(); cursor.onsuccess = () => { const row = cursor.result; if (row) { row.update({...row.value, created: Date.now() - 86400001}); row.continue(); } }; tx.oncomplete = () => { db.close(); resolve(); }; tx.onabort = reject; }; }); return true;")
            assert execute_async("return (await ReconShares.list()).length") == 0
            navigate(BASE + "/review")
            wait("return !!document.querySelector('#t-1 select')")
            assert execute("return typeof htmx !== 'undefined' && !htmx.config.allowEval && !htmx.config.allowScriptTags")
            # Quick edit: HTMX refreshes the list, status counts and ready totals in place.
            execute("window.reconSmokeMarker = 'no-navigation'; return true")
            click("#t-1 option[value=personal]")
            execute("document.querySelector('#category-1').value = 'Shopping'; return true")
            click("#t-1 form.quick button")
            wait("return document.body.textContent.includes('Saved SYNTHETIC SHOP · Ready.')")
            assert execute("return window.reconSmokeMarker") == "no-navigation", "Expected HTMX update, not full-page fallback"
            assert execute("return !document.querySelector('#t-1') && !!document.querySelector('#t-2')")
            assert execute("return document.body.textContent.includes('Ready (1)') && document.body.textContent.includes('£12.34')")
            # Restart and re-import: nothing duplicates and choices persist.
            stop(app)
            app, url = start_app(data)
            navigate(BASE + "/review")
            assert execute("return !!document.querySelector('input[name=password]')")
            sign_in(url)
            import_file()
            assert execute("return document.body.textContent.includes('2 already known')")
            navigate(BASE + "/review?status=ready")
            wait("return !!document.querySelector('#t-1')")
            # A catalogue fills blank details on open transactions.
            navigate(BASE + "/merchants")
            field = find("form[action='/merchants/catalogue'] input[type=file]")
            call("POST", prefix + "/element/" + field + "/value", {"text": str(ROOT / "tests/fixtures/merchants.csv")})
            click("form[action='/merchants/catalogue'] button")
            wait("return document.body.textContent.includes('Catalogue imported')")
            # A new name can be saved as another name for an existing merchant.
            navigate(BASE + "/merchants?merchant=Synthetic%20Shop%20Online")
            assert execute("return !document.querySelector('#new-merchant').hidden && document.querySelector('#alias-merchant').hidden")
            click("input[name=kind][value=alias]")
            assert execute("return document.querySelector('#new-merchant').hidden && !document.querySelector('#alias-merchant').hidden && document.querySelector('#alias-merchant select').required")
            execute("document.querySelector('#alias-merchant select').value = 'SYNTHETIC SHOP'; return true")
            click("#merchant-form button")
            wait("return document.body.textContent.includes('Saved as another name for an existing merchant')")
            assert execute("return [...document.querySelectorAll('form.alias')].some(form => form.textContent.includes('Synthetic Shop Online'))")
            # Inline edit: Edit reveals the row's fields, Cancel restores them, Save submits.
            row = "[data-edit-row]:has(input[value='SYNTHETIC SHOP'])"
            click(row + " [data-start-edit]")
            assert execute("const row = document.querySelector(" + json.dumps(row) + "); return !row.querySelector('input[name=description]').hidden && row.querySelector('[data-start-edit]').hidden && document.activeElement.name === 'merchant'")
            execute("document.querySelector(" + json.dumps(row + " input[name=description]") + ").value = 'Changed then cancelled'; return true")
            click(row + " [data-cancel]")
            assert execute("const row = document.querySelector(" + json.dumps(row) + "); return row.querySelector('input[name=description]').hidden && row.querySelector('input[name=description]').value !== 'Changed then cancelled'")
            click(row + " [data-start-edit]")
            execute("document.querySelector(" + json.dumps(row + " input[name=description]") + ").value = 'Edited inline'; return true")
            click(row + " button[data-edit]")
            wait("return document.body.textContent.includes('Merchant updated.') && document.body.textContent.includes('Edited inline')")
            navigate(BASE + "/review")
            wait("return document.querySelector('#t-2')?.textContent.includes('Synthetic groceries 🛍️')")
            # Bulk changes apply to the selection.
            click("#t-2 input[type=checkbox]")
            assert execute("return document.querySelector('#selection-count').textContent") == "1 selected"
            execute("document.querySelector('#bulk select[name=account]').value = 'joint'; return true")
            click("#bulk button")
            wait("return document.body.textContent.includes('Ready (2)') && !document.querySelector('#t-2')")
            # The transaction page changes handling and returns to the same list.
            navigate(BASE + "/transactions/1?status=all")
            click("input[name=handling][value=external]")
            click("form.panel button")
            wait("return location.search.includes('status=all') && document.querySelector('#t-1')?.textContent.includes('Done')")
            navigate(BASE + "/rules")
            assert execute("return [...document.querySelectorAll('#rule-merchant option')].some(o => o.value === 'SYNTHETIC SHOP') && ![...document.querySelectorAll('#rule-merchant option')].some(o => o.value === 'Synthetic Shop Online')")
            assert execute("return [...document.querySelector('form.panel select[name=card]').options].map(o => o.value).join(',') === ',0000'")
            execute("document.querySelector('#rule-merchant').value = 'SYNTHETIC SHOP'; document.querySelector('form.panel select[name=account]').value = 'joint'; return true")
            click("form.panel button")
            wait("return document.body.textContent.includes('Rule saved.')")
            # Inline edit: the row's merchant list is filled from the add form; Cancel restores it.
            click("[data-edit-row] [data-start-edit]")
            assert execute("const s = document.querySelector('[data-edit-row] select[name=merchant]'); return !s.hidden && s.options.length > 1 && s.value === 'SYNTHETIC SHOP'")
            assert execute("const row = document.querySelector('[data-edit-row]'); row.querySelector('select[name=merchant]').value = 'SYNTHETIC CAFE, TEST'; row.querySelector('select[name=account]').value = 'personal'; return row.querySelector('select[name=merchant]').value === 'SYNTHETIC CAFE, TEST'")
            click("[data-edit-row] [data-cancel]")
            assert execute("const row = document.querySelector('[data-edit-row]'); return row.querySelector('select[name=merchant]').hidden && row.querySelector('select[name=merchant]').value === 'SYNTHETIC SHOP' && row.querySelector('select[name=account]').value === 'joint'")
            click("[data-edit-row] [data-start-edit]")
            execute("document.querySelector('[data-edit-row] select[name=card]').value = '0000'; return true")
            click("[data-edit-row] button[data-edit]")
            wait("return document.body.textContent.includes('Rule saved.') && document.querySelector('[data-edit-row] [data-view]').textContent === 'SYNTHETIC SHOP' && document.querySelectorAll('[data-edit-row] span[data-view]')[1].textContent === '0000'")
            # Run preview: one transfer per account, destinations required first.
            navigate(BASE + "/run")
            assert execute("return document.body.textContent.includes('Save the account and pot IDs in Settings.') && !document.querySelector('form[action=\"/monzo/connect\"]')")
            navigate(BASE + "/settings")
            execute("document.querySelector('input[name=personal_account]').value = 'acc_smoke_personal'; document.querySelector('input[name=personal_pot]').value = 'pot_smoke_personal'; document.querySelector('input[name=joint_account]').value = 'acc_smoke_joint'; document.querySelector('input[name=joint_pot]').value = 'pot_smoke_joint'; return true")
            click("form button")
            wait("return document.body.textContent.includes('Settings saved.')")
            navigate(BASE + "/run")
            # Running needs a Monzo connection first; never follow it to Monzo in browser checks.
            assert execute("return !!document.querySelector('form[action=\"/monzo/connect\"] input[name=back][value=\"/run\"]') && !document.body.textContent.includes('Send transfers') && document.body.textContent.includes('acc_smoke_joint → pot_smoke_joint')")
            # Connect really leaves for the (stand-in) Monzo login: the CSP must allow the redirect.
            click("form[action='/monzo/connect'] button")
            wait("return location.href.startsWith(" + json.dumps(FAKE_MONZO_URL + "?client_id=oauth2client_smoke&redirect_uri=") + ") && document.title === 'Fake Monzo login'")
            assert execute("return new URLSearchParams(location.search).get('redirect_uri')") == BASE + "/monzo/callback"
            assert execute("return /^[0-9a-f]{64}$/.test(new URLSearchParams(location.search).get('state'))")
            # Monzo's callback page posts the code straight back; an unknown login is refused.
            navigate(BASE + "/monzo/callback?code=synthetic&state=" + "0" * 64)
            wait("return location.pathname === '/monzo/complete' && document.body.textContent.includes('expired or was already used')")
            # Recurring budgets: real forms, separate start days, spending drilldown,
            # period navigation and a narrow Android-sized viewport.
            navigate(BASE + "/budgets/personal/edit")
            execute("document.querySelector('[name=start_day]').value = '31'; document.querySelector('[name=\"amount:Shopping\"]').value = '10.00'; return true")
            click("form button")
            wait("return document.body.textContent.includes('Budget saved.')")
            navigate(BASE + "/budgets?account=personal&date=2026-10-01")
            assert execute("return document.body.textContent.includes('2026-09-30 → 2026-10-30') && document.body.textContent.includes('Over budget')")
            click(".budget-purchases summary")
            assert execute("return !!document.querySelector('.budget-purchases a[href=\"/transactions/1\"]')")
            call("POST", prefix + "/window/rect", {"width": 390, "height": 844})
            assert execute("return document.documentElement.scrollWidth <= window.innerWidth"), "Budget page should scroll tables, not the whole page"
            navigate(BASE + "/review?status=all")
            wait("return !!document.querySelector('#t-1')")
            assert execute("return document.documentElement.scrollWidth <= window.innerWidth"), "Review page should scroll tables, not the whole page"
            navigate(BASE + "/budgets/joint/edit")
            execute("document.querySelector('[name=start_day]').value = '25'; document.querySelector('[name=\"amount:Shopping\"]').value = '200.00'; return true")
            click("form button")
            wait("return document.body.textContent.includes('Budget saved.')")
            navigate(BASE + "/budgets?account=joint&date=2026-02-28")
            assert execute("return document.body.textContent.includes('2026-02-25 → 2026-03-24') && document.body.textContent.includes('£200.00')")
            click("nav[aria-label='Period navigation'] a")
            wait("return document.body.textContent.includes('2026-01-25 → 2026-02-24')")
            call("POST", prefix + "/window/rect", {"width": 1280, "height": 900})
            # Never submit a token or invoke a financial endpoint in browser checks.
            # Seed a pending transfer with two possible Monzo matches to check its recovery UI.
            stop(app)
            with sqlite3.connect(Path(data) / "recon.sqlite3") as db:
                db.execute("""INSERT INTO transfers(id,allocation,account_id,pot_id,amount_pence,note,status,message,candidates)
                    VALUES('11111111-2222-4333-8444-555555555555','joint','acc_smoke_joint','pot_smoke_joint',1234,'Synthetic note','pending','Synthetic message',
                    '[{"id":"tx_a","created":"2026-12-01T10:00:00Z"},{"id":"tx_b","created":"2026-12-01T10:00:01Z"}]')""")
                db.execute("UPDATE transactions SET transfer_id='11111111-2222-4333-8444-555555555555' WHERE id=2")
            app, url = start_app(data)
            sign_in(url)
            navigate(BASE + "/run")
            assert execute("return document.body.textContent.includes(\"hasn't finished\") && !document.body.textContent.includes('Send transfers')")
            navigate(BASE + "/transfers")
            assert execute("return document.body.textContent.includes('Pending') && document.body.textContent.includes('Synthetic message')")
            navigate(BASE + "/transfers/11111111-2222-4333-8444-555555555555")
            assert execute("return !!document.querySelector('form[action=\"/monzo/connect\"] input[name=back][value=\"/transfers/11111111-2222-4333-8444-555555555555\"]') && !document.querySelector('form[action$=\"/retry\"]') && document.body.textContent.includes('Synthetic message')")
            assert execute("return [...document.querySelectorAll('form input[name=csrf]')].every(input => input.value.length > 0)")
            navigate(BASE + "/transactions/2")
            assert execute("return document.body.textContent.includes('on a transfer') && !document.querySelector('select[name=account]')")
            navigate(BASE + "/settings")
            assert execute("return document.querySelector('input[name=personal_account]').value === 'acc_smoke_personal' && document.querySelector('input[name=joint_pot]').value === 'pot_smoke_joint'")
            navigate(BASE + "/logout")
            click("button[type=submit]")
            wait("return !!document.querySelector('input[name=password]')")
            navigate(BASE + "/review")
            assert execute("return location.pathname === '/login'")
            print("Browser smoke passed: password login/logout, SIGTERM/restart, Android sharing, import and re-import, HTMX quick edits, catalogue defaults, merchant aliases, bulk edits, handling, account rules and inline rule edits, settings, run preview, Monzo connect step and callback, budgets, and pending-transfer recovery UI.")
        finally:
            if session:
                try:
                    call("DELETE", "/session/" + session)
                except Exception:
                    pass
            stop(app)
            stop(driver)


if __name__ == "__main__":
    run()
