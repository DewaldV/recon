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
import time
from urllib.request import Request, urlopen

ROOT = Path(__file__).resolve().parent.parent
ELEMENT = "element-6066-11e4-a52e-4f735466cecf"
PASSWORD = "synthetic-browser-password"


def call(method, path, data=None):
    body = None if data is None else json.dumps(data).encode()
    request = Request("http://127.0.0.1:4444" + path, body, method=method)
    request.add_header("Content-Type", "application/json")
    with urlopen(request, timeout=30) as response:
        result = json.load(response)["value"]
    if isinstance(result, dict) and "error" in result:
        raise RuntimeError("WebDriver command failed: " + result["error"])
    return result


def start_app(directory):
    password_hash = Path(directory) / "password-hash"
    if not password_hash.exists():
        result = subprocess.run(
            [str(ROOT / "target/debug/recon"), "--hash-password"],
            input=PASSWORD, capture_output=True, text=True, check=True,
        )
        password_hash.write_text(result.stdout)
        password_hash.chmod(0o600)
    process = subprocess.Popen(
        [str(ROOT / "target/debug/recon"), "--data-dir", directory,
         "--password-hash-file", str(password_hash)],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
    )
    for line in process.stdout:
        if line.startswith("http://127.0.0.1:7310/login"):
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
                wait("return document.body.textContent.includes('3 source records accounted for')")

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
            wait("return document.body.textContent.includes('3 source records accounted for')")
            navigate("http://127.0.0.1:7310/share")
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
            navigate("http://127.0.0.1:7310/review")
            wait("return !!document.querySelector('#review-1 select')")
            assert execute("return typeof htmx !== 'undefined' && !htmx.config.allowEval && !htmx.config.allowScriptTags")
            execute("window.reconSmokeMarker = 'no-navigation'; return true")
            execute("document.querySelector('#bulk-review textarea[name=description]').value = 'Keep this draft'; return true")
            click("#review-1 option[value=personal]")
            click("#review-2 option[value=joint]")
            assert execute("return document.querySelector('#account-edit-count').textContent.includes('2 unsaved')")
            assert execute("return document.querySelectorAll('tr[id^=review-] button').length === 0")
            click("#save-page-accounts")
            wait("return document.querySelector('#review-1 input[name=original_1]').value === 'personal' && document.querySelector('#review-2 input[name=original_2]').value === 'joint'")
            assert execute("return window.reconSmokeMarker") == "no-navigation", "Expected HTMX update, not full-page fallback"
            assert execute("return document.querySelector('#review-1 select').value") == "personal"
            assert execute("return document.querySelector('#bulk-review textarea[name=description]').value") == "Keep this draft"
            assert execute("return document.activeElement.id") == "account-2"
            assert execute("return document.querySelector('#review-1 input[type=checkbox]').form.id") == "bulk-review"
            assert execute("return document.body.textContent.includes('missing account 0')")
            # A page save must refresh filter membership, not leave a stale row.
            navigate("http://127.0.0.1:7310/review?account=joint")
            wait("return !!document.querySelector('#review-2 select')")
            click("#review-2 option[value=personal]")
            click("#save-page-accounts")
            wait("return document.body.textContent.includes('0 distinct purchases')")
            navigate("http://127.0.0.1:7310/review")
            wait("return !!document.querySelector('#review-1 select')")
            call("POST", prefix + "/refresh", {})
            wait("return document.querySelector('#review-1 select')?.value === 'personal'")
            stop(app)
            app, url = start_app(data)
            navigate("http://127.0.0.1:7310/review")
            assert execute("return !!document.querySelector('input[name=password]')")
            sign_in(url)
            wait("return !!document.querySelector('input[type=file]')")
            import_file()
            navigate("http://127.0.0.1:7310/review")
            wait("return document.querySelector('#review-1 select')?.value === 'personal'")
            assert execute("return document.querySelectorAll('tr[id^=review-]').length") == 2
            # Increment 2: catalogue preview, coalescing, bulk review, and overrides.
            navigate("http://127.0.0.1:7310/merchants")
            wait("return !!document.querySelector('form[action=\"/review/catalogue\"]')")
            field = find("form[action='/review/catalogue'] input[type=file]")
            catalogue_path = str(ROOT / "tests/fixtures/merchants.csv")
            call("POST", prefix + "/element/" + field + "/value", {"text": catalogue_path})
            click("form[action='/review/catalogue'] button")
            wait("return document.body.textContent.includes('Import merchant catalogue')")
            assert execute("return document.querySelectorAll('input[name^=record_]:checked').length") == 2
            click("input[name=allow_categories]")
            click("form button")
            navigate("http://127.0.0.1:7310/review")
            wait("return document.body.textContent.includes('Synthetic groceries 🛍️')")
            click("#review-1 input[type=checkbox]")
            click("#review-2 input[type=checkbox]")
            click("button[value=accounts]")
            wait("return document.body.textContent.includes('2 potentially affected purchases')")
            click("form button")
            wait("return !!document.querySelector('#review-1')")
            navigate("http://127.0.0.1:7310/review?view=complete&import_id=")
            wait("return document.body.textContent.includes('2 distinct purchases')")
            click("#review-1 input[type=checkbox]")
            execute("document.querySelector('#bulk-review input[name=category]').value = 'Shopping'; document.querySelector('#bulk-review textarea').value = 'Explicit override 🧾'; return true")
            click("button[value=details]")
            wait("return document.body.textContent.includes('Explicit override 🧾')")
            click("form button")
            wait("return document.querySelector('#review-1').textContent.includes('Explicit override 🧾')")
            navigate("http://127.0.0.1:7310/merchants?q=SYNTHETIC%20SHOP")
            execute("document.querySelector('input[value=default]').form.querySelector('textarea').value = 'Changed default'; return true")
            click("#merchant-default button")
            wait("return document.body.textContent.includes('1 purchases have explicit overrides')")
            click("form button")
            navigate("http://127.0.0.1:7310/review")
            wait("return document.querySelector('#review-2').textContent.includes('Changed default')")
            assert execute("return document.querySelector('#review-1').textContent.includes('Explicit override 🧾')")
            click("#review-1 input[type=checkbox]")
            click("button[value=details]")
            wait("return document.body.textContent.includes('Set selected purchase overrides')")
            click("form button")
            wait("return document.querySelector('#review-1').textContent.includes('Changed default')")
            stop(app)
            app, url = start_app(data)
            sign_in(url)
            wait("return !!document.querySelector('input[type=file]')")
            navigate("http://127.0.0.1:7310/review?view=complete")
            wait("return document.body.textContent.includes('2 distinct purchases')")
            assert execute("return document.querySelector('#review-1').textContent.includes('Changed default')")
            navigate("http://127.0.0.1:7310/rules")
            execute("const search = document.querySelector('#rule-merchant-search'); search.value = 'no such merchant'; search.dispatchEvent(new Event('input', {bubbles:true})); return true")
            assert execute("return document.querySelector('#rule-search-status').textContent.includes('0 merchants')")
            execute("const search = document.querySelector('#rule-merchant-search'); search.value = 'synthetic shop'; search.dispatchEvent(new Event('input', {bubbles:true})); return true")
            click("#rule-merchant option[value='SYNTHETIC SHOP']")
            assert execute("return document.querySelector('#rule-card option[value=\"0000\"]').textContent.includes('used for this merchant')")
            click("#rule-picker button")
            wait("return !!document.querySelector('#account-rule-editor')")
            execute("document.querySelector('select[name=account]').value = 'joint'; return true")
            click("#account-rule-editor button")
            wait("return document.body.textContent.includes('Approve account rule')")
            assert execute("return document.body.textContent.includes('2 explicit account choices preserved')")
            click("form button")
            wait("return !!document.querySelector('#account-rule-editor')")
            assert execute("return document.querySelector('select[name=account]').value === 'joint'")
            execute("document.querySelector('select[name=account]').value = ''; return true")
            click("#account-rule-editor button")
            wait("return document.body.textContent.includes('Approve account rule')")
            click("form button")
            wait("return !!document.querySelector('#account-rule-editor')")
            assert execute("return document.querySelector('select[name=account]').value === ''")
            execute("document.querySelector('select[name=account]').value = 'personal'; return true")
            click("#account-rule-editor button")
            wait("return document.body.textContent.includes('Approve account rule')")
            click("form button")
            wait("return !!document.querySelector('#account-rule-editor')")
            assert execute("return document.querySelector('tbody').textContent.includes('personal')")
            # One global queue: external funding, staging, source dispositions, and final preview.
            navigate("http://127.0.0.1:7310/review?view=all")
            click("#review-1 input[type=checkbox]")
            execute("document.querySelector('#bulk-review select[name=handling]').value = 'external'; document.querySelector('#bulk-review textarea[name=reason]').value = 'Synthetic partner already funded the pot'; return true")
            click("button[value=handling]")
            wait("return document.body.textContent.includes('Set purchase handling state')")
            click("form button")
            wait("return document.querySelector('#review-1').textContent.includes('Handled externally')")
            click("#review-2 input[type=checkbox]")
            click("button[value=stage]")
            wait("return document.body.textContent.includes('Stage reviewed purchases')")
            click("form button")
            wait("return document.querySelector('#review-2').textContent.includes('Staged')")
            assert execute("return location.search.includes('view=all')"), "Bulk confirmation retains filters"
            click("#review-2 input[type=checkbox]")
            click("button[value=unstage]")
            wait("return document.body.textContent.includes('Return purchases to review')")
            click("form button")
            wait("return !!document.querySelector('#review-2')")
            navigate("http://127.0.0.1:7310/review/2/edit?view=all")
            execute("document.querySelector('textarea[name=description]').value = 'Individually reviewed note'; return true")
            click("button[value=stage]")
            wait("return document.querySelector('#review-2')?.textContent.includes('Staged')")
            assert execute("return document.querySelector('#review-2').textContent.includes('Individually reviewed note')")
            navigate("http://127.0.0.1:7310/run")
            assert execute("return document.body.textContent.includes('£12.34') && !document.querySelector('input[name=token]')")
            navigate("http://127.0.0.1:7310/imports/1")
            execute("document.querySelector('textarea[name=reason]').value = 'Synthetic exception explicitly excluded from funding'; return true")
            click("form button")
            wait("return document.body.textContent.includes('Confirm source exception disposition')")
            click("form button")
            navigate("http://127.0.0.1:7310/run")
            assert execute("return document.body.textContent.includes('Save the account and pot IDs') && !document.querySelector('input[name=token]')")
            navigate("http://127.0.0.1:7310/settings")
            execute("document.querySelector('input[name=personal_account]').value = 'acc_smoke_personal'; document.querySelector('input[name=personal_pot]').value = 'pot_smoke_personal'; document.querySelector('input[name=joint_account]').value = 'acc_smoke_joint'; document.querySelector('input[name=joint_pot]').value = 'pot_smoke_joint'; return true")
            click("form button")
            wait("return document.body.textContent.includes('Destination settings saved.')")
            navigate("http://127.0.0.1:7310/run")
            assert execute("return !!document.querySelector('input[name=token]') && document.body.textContent.includes('Confirm and run recon')")
            assert execute("return !document.querySelector('input[name=personal_account]') && !document.querySelector('input[name=joint_account]')")
            # Recurring budgets: real forms, separate start days, spending drilldown,
            # period navigation and a narrow Android-sized viewport.
            navigate("http://127.0.0.1:7310/budgets/personal/edit")
            execute("document.querySelector('[name=start_day]').value = '31'; document.querySelector('[name=\"amount:Shopping\"]').value = '10.00'; return true")
            click("form button")
            wait("return document.body.textContent.includes('Budget saved.')")
            navigate("http://127.0.0.1:7310/budgets?account=personal&date=2026-10-01")
            assert execute("return document.body.textContent.includes('2026-09-30 → 2026-10-30') && document.body.textContent.includes('Over budget')")
            click(".budget-purchases summary")
            assert execute("return !!document.querySelector('.budget-purchases a[href=\"/review/1/edit\"]')")
            call("POST", prefix + "/window/rect", {"width": 390, "height": 844})
            assert execute("return document.documentElement.scrollWidth <= window.innerWidth"), "Budget page should scroll tables, not the whole page"
            navigate("http://127.0.0.1:7310/budgets/joint/edit")
            execute("document.querySelector('[name=start_day]').value = '25'; document.querySelector('[name=\"amount:Shopping\"]').value = '200.00'; return true")
            click("form button")
            wait("return document.body.textContent.includes('Budget saved.')")
            navigate("http://127.0.0.1:7310/budgets?account=joint&date=2026-02-28")
            assert execute("return document.body.textContent.includes('2026-02-25 → 2026-03-24') && document.body.textContent.includes('£200.00')")
            click("nav[aria-label='Period navigation'] a")
            wait("return document.body.textContent.includes('2026-01-25 → 2026-02-24')")
            call("POST", prefix + "/window/rect", {"width": 1280, "height": 900})
            # Never submit a token or invoke a financial endpoint in browser checks.
            stop(app)
            app, url = start_app(data)
            sign_in(url)
            wait("return !!document.querySelector('input[type=file]')")
            navigate("http://127.0.0.1:7310/run")
            assert execute("return document.body.textContent.includes('£12.34')")
            navigate("http://127.0.0.1:7310/settings")
            assert execute("return document.querySelector('input[name=personal_account]').value === 'acc_smoke_personal' && document.querySelector('input[name=joint_pot]').value === 'pot_smoke_joint' && !document.querySelector('input[name=token]')")
            navigate("http://127.0.0.1:7310/budgets/personal/edit")
            assert execute("return document.querySelector('[name=start_day]').value === '31' && document.querySelector('[name=\"amount:Shopping\"]').value === '10.00'")
            navigate("http://127.0.0.1:7310/review?view=staged")
            wait("return document.body.textContent.includes('1 distinct purchases')")
            assert execute("return !document.querySelector('#review-1') && !!document.querySelector('#review-2')")
            # Seed a synthetic deposits-only run to verify its recovery UI without
            # sending any requests to Monzo.
            stop(app)
            with sqlite3.connect(Path(data) / "recon.sqlite3") as db:
                db.execute("INSERT INTO recon_runs(id,status) VALUES(1,'active')")
                db.execute("""INSERT INTO run_operations(id,run_id,purchase_id,allocation,account_id,pot_id,amount_pence,note,merchant,signature,snapshot,dedupe_id)
                    VALUES(1,1,2,'personal','acc_smoke_personal','pot_smoke_personal',1234,'Synthetic pending note','Synthetic shop','synthetic','{}','synthetic_key')""")
                db.execute("INSERT INTO operation_events(operation_id,deposit,note,message) VALUES(1,'confirmed','pending','Synthetic legacy deposit')")
            app, url = start_app(data)
            sign_in(url)
            wait("return !!document.querySelector('input[type=file]')")
            navigate("http://127.0.0.1:7310/runs/1")
            assert execute("return document.body.textContent.includes('Resume recon') && document.body.textContent.includes('Synthetic pending note')")
            assert execute("return document.querySelectorAll('input[name=token]').length === 1 && !document.querySelector('input[name=transaction]') && !document.querySelector('input[name=confirmed]')")
            assert execute("return document.querySelector('form[action=\"/runs/1/resume\"] input[name=csrf]').value.length > 0")
            navigate("http://127.0.0.1:7310/logout")
            click("button[type=submit]")
            wait("return !!document.querySelector('input[name=password]')")
            navigate("http://127.0.0.1:7310/review")
            assert execute("return location.pathname === '/login'")
            print("Browser smoke passed: password login/logout, SIGTERM/restart, import, draft/focus preservation, merchant review, account rules, budgets, staging, source dispositions, run preview, and token-only automatic-note recovery UI.")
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
