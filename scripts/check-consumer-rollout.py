"""Rehearse L2 against the built binaries, an isolated native database, loopback SMTP and KulaMail."""
import argparse
import contextlib
import email
import email.policy
import json
import os
from pathlib import Path
import socket
import socketserver
import subprocess
import tempfile
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid

BIN = Path("target/debug").resolve()
PG = os.getenv("GELYAN_DEV_PG", "127.0.0.1:5432")
ADMIN_PASSWORD = "RolloutPassword!2026"
DB = "gelyan_rollout_" + uuid.uuid4().hex + "_e2e"


def url(role, database=DB):
    password = os.getenv("GELYAN_DEV_" + role.upper() + "_PASSWORD", f"gelyan_{role}_dev")
    return f"postgres://gelyan_{role}:{urllib.parse.quote(password, safe='')}@{PG}/{database}"


def sql(statement, database=DB):
    return subprocess.check_output(
        ["psql", "-X", url("migrator", database), "-v", "ON_ERROR_STOP=1", "-qAtc", statement],
        text=True,
    ).strip()


class Relay(socketserver.StreamRequestHandler):
    def handle(self):
        self.server.connections += 1
        self.wfile.write(b"220 loopback ESMTP\r\n")
        for line in self.rfile:
            if line.startswith(b"MAIL") and self.server.outage:
                self.wfile.write(b"451 Try later\r\n")
                return
            if line.startswith(b"QUIT"):
                self.wfile.write(b"221 Bye\r\n")
                return
            if line.startswith(b"DATA"):
                self.wfile.write(b"354 Proceed\r\n")
                raw = bytearray()
                for part in self.rfile:
                    if part == b".\r\n":
                        break
                    raw.extend(part)
                self.server.messages.append(email.message_from_bytes(bytes(raw), policy=email.policy.default))
            self.wfile.write(b"250 OK\r\n")


def wait_for(predicate, seconds=12):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        if predicate():
            return
        time.sleep(0.2)
    raise AssertionError("Timed out waiting for " + predicate.__name__)


@contextlib.contextmanager
def server(directory, error=None, bind=None, **options):
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        bind = bind or "127.0.0.1:" + str(sock.getsockname()[1])
    env = dict(PATH=os.environ["PATH"], DATABASE_URL=url("app"),
               GELYAN_PRIVACY_DATABASE_URL=url("privacy"), GELYAN_BIND_ADDR=bind,
               GELYAN_WORKER_POLL_MS="100", GELYAN_MASTER_KEY="ad" * 32,
               GELYAN_BANK_TRANSFER_ENABLED="false", GELYAN_TERMS_VERSION="l2-1",
               GELYAN_TERMS_FILE="terms.txt", GELYAN_MEDIATOR_NAME="Médiation Test",
               GELYAN_MEDIATOR_CONTACT="1 rue Exemple, Paris",
               GELYAN_MEDIATOR_URL="https://mediation.example.org")
    env.update(options)
    log = Path(directory) / "server.log"
    with log.open("w") as stream:
        process = subprocess.Popen([BIN / "gelyan-server"], env=env, cwd=directory,
                                   stdout=stream, stderr=subprocess.STDOUT)

    def call(path, body=None, headers=None):
        request = urllib.request.Request("http://" + bind + "/api/store/v1/" + path,
            data=json.dumps(body).encode() if body else None,
            headers={"Content-Type": "application/json", **(headers or {})})
        with urllib.request.urlopen(request, timeout=5) as response:
            return json.load(response)

    def listening():
        if process.poll() is not None:
            raise AssertionError(log.read_text()[-1500:])
        try:
            return bool(call("bootstrap"))
        except urllib.error.URLError:
            return False

    try:
        if error:
            assert process.wait(timeout=10) != 0 and error in log.read_text(), log.read_text()[-1200:]
        else:
            wait_for(listening)
        yield call
    finally:
        if process.poll() is None:
            process.terminate()
            process.wait(timeout=10)


def file(call, reference, receipt_email="lea@example.invalid"):
    return call("withdrawals", dict(given_name="Léa", family_name="Martin",
                submitted_order_reference=reference, receipt_email=receipt_email),
                {"Idempotency-Key": str(uuid.uuid4())})


def rehearse(directory, relay, full_retry_window):
    (Path(directory) / "terms.txt").write_text("CGV de test")
    for action in ("migrate", "seed"):
        subprocess.run([BIN / "gelyan-cli", "--database-url", url("migrator"), action],
                       check=True, cwd=directory, stdout=subprocess.DEVNULL)
    with server(directory, error="Complete the live seller"):
        pass
    sql("""UPDATE legal_entities SET legal_name='Atelier local',siren='123456789',legal_form='SAS',
          share_capital_display='10 000 €',registration='RCS Paris 123456789',vat_number='FR00123456789',
          legal_address='{"street_line1":"3 rue Exemple","postcode":"75001","city":"Paris","country_code":"FR"}',
          contact_email='vendeur@example.invalid',public_phone='0199000001',publication_director='Léa Exemple',
          hosting_provider='Hébergeur local',hosting_address='1 rue Exemple, Paris', hosting_phone='0199000002',
          privacy_recipients='Équipe de test et relais local',privacy_transfers='Aucun transfert'""")
    with server(directory, error="Complete the live seller"):
        pass
    sql("UPDATE legal_entities SET contact_email='vendeur@atelier.example.org'")
    sql("""WITH second AS (INSERT INTO legal_entities(code,legal_name,contact_email)
        VALUES ('second','Second','second@atelier.local') RETURNING id),
        ch AS (INSERT INTO channels(code,legal_entity_id,name,base_currency,default_country)
        SELECT 'second',id,'Second','EUR','FR' FROM second RETURNING id)
        INSERT INTO stores(channel_id,code,name,base_url)
        SELECT id,'second','Second','https://second.example.org' FROM ch""")
    with server(directory, error="exactly one active selling entity"):
        pass
    sql("UPDATE stores SET is_active=false WHERE code='second'")
    with server(directory, error="GELYAN_WORKER_ENABLED", GELYAN_WORKER_ENABLED="false",
                GELYAN_ALLOW_UNIMPLEMENTED_WITHDRAWAL="true"):
        assert "GELYAN_ALLOW_UNIMPLEMENTED_WITHDRAWAL is obsolete" in (Path(directory) / "server.log").read_text()
    with server(directory, error="mail sender"):
        pass
    with server(directory, error="GELYAN_WITHDRAWAL_URL", GELYAN_WITHDRAWAL_URL="http://unsafe.example.org"):
        pass
    with server(directory, error="GELYAN_MEDIATOR_NAME", GELYAN_MEDIATOR_NAME=""):
        pass
    with server(directory, GELYAN_PREPRODUCTION="true", GELYAN_WORKER_ENABLED="false") as call:
        boot = call("bootstrap")
        assert not boot["native_withdrawal"] and not boot.get("terms_version")
        address = dict(first_name="Léa", last_name="Martin", street_line1="1 rue Exemple",
                       city="Paris", postcode="75001", country_code="FR")
        try:
            call("checkout/place-order", dict(customer_email="lea@example.invalid", customer_first_name="Léa",
                 customer_last_name="Martin", billing_address=address, payment_provider_code="bank_transfer",
                 terms_accepted=True, terms_version="invented", expected_grand_total=dict(amount="1.00", currency="EUR")),
                 {"X-Cart-Token": "a" * 64})
        except urllib.error.HTTPError as error:
            assert error.code == 409 and json.load(error)["type"] == "urn:gelyan:error:checkout_closed"
        else:
            raise AssertionError("Pre-production accepted a fabricated checkout")
    print("Pre-production closed, missing prerequisites rejected")
    sql(f"""INSERT INTO config_values(scope_type,module_id,path,value_json)
        VALUES ('global','core_mail','sender_email','"shop@example.invalid"'),
               ('global','core_mail','smtp_host','"127.0.0.1"'),
               ('global','core_mail','smtp_port','{relay.server_address[1]}'),
               ('global','core_mail','smtp_security','"none"')""")
    external = "https://service.example.org/withdraw"
    with server(directory, GELYAN_WITHDRAWAL_URL=external) as call:
        boot = call("bootstrap")
        assert boot["registered_office"].endswith("France")
        assert boot["seller_notice"]["hosting_provider"] == "Hébergeur local"
        assert boot["seller_notice"]["privacy_days"] > 0
        assert boot["withdrawal_url"] == external and not boot["native_withdrawal"]
        assert all(field in call("terms")["text"] for field in boot["mediator"].values())
    print("External destination wins, published terms match the mediator")
    # P1.4g: with no GELYAN_TERMS_VERSION the live guard accepts the terms already registered in
    # the database (the last deployment-managed version) and the storefront reads it from there.
    with server(directory, GELYAN_TERMS_VERSION="", GELYAN_TERMS_FILE="") as call:
        boot = call("bootstrap")
        assert boot["terms_version"] == "l2-1", boot.get("terms_version")
        assert call("terms")["version"] == "l2-1"
    print("Admin-managed terms start from the last registered database version")
    with server(directory, error="different text", GELYAN_MEDIATOR_NAME="Other"):
        pass
    sql("REVOKE INSERT ON withdrawal_requests FROM gelyan_app")
    with server(directory, error="apply withdrawal"):
        pass
    sql("GRANT INSERT ON withdrawal_requests TO gelyan_app")
    with server(directory) as call:
        assert call("bootstrap")["native_withdrawal"] and relay.connections == 0
        first = file(call, "CONTRAT-1")
        wait_for(lambda: sql("SELECT count(*) FROM email_outbox WHERE failure_code='smtp_rejected'") == "1")
        second = file(call, "CONTRAT-2")
        wait_for(lambda: sql("SELECT count(*) FROM email_outbox WHERE failure_code='smtp_rejected'") == "2")
        assert "priority withdrawal receipt delayed" in (Path(directory) / "server.log").read_text()
        assert sql("""SELECT count(*) FROM async_jobs j JOIN email_outbox e
                   ON j.payload->>'email_id'=e.id::text WHERE j.priority=1 AND e.status='pending'""") == "2"
        ids = set(sql("SELECT message_id FROM email_outbox").splitlines())
        print("SMTP 451, two priority receipts queued, alert observed")
        # Exercise the former exhaustion boundary on every gate. The extended
        # run also checks the last automatic handoff and every alert threshold.
        failures = 79 if full_retry_window else 8
        scheduled_seconds = 0
        for attempt in range(1, failures + 1):
            wait_for(lambda: sql(f"""SELECT count(*) FROM email_outbox e JOIN async_jobs j ON e.active_job_id=j.id
                  WHERE e.attempts={attempt} AND e.status='pending' AND j.status='pending'""") == "2")
            delays = sql("SELECT round(extract(epoch FROM run_at-updated_at)) FROM email_outbox").splitlines()
            expected = min(3600, 30 * 2 ** (attempt - 1))
            assert delays == [str(expected)] * 2, (attempt, delays, expected)
            scheduled_seconds += int(delays[0])
            if attempt < failures:
                sql("UPDATE async_jobs SET run_at=now() WHERE job_type='email.deliver' AND status='pending'")
        alerts = (Path(directory) / "server.log").read_text().count("priority withdrawal receipt delayed")
        assert alerts == (8 if full_retry_window else 4)
        if full_retry_window:
            assert scheduled_seconds > 72 * 3600
        print(f"{failures} failures per receipt, {scheduled_seconds} seconds of scheduled backoff")
        relay.outage = False
        sql("UPDATE async_jobs SET run_at=now() WHERE job_type='email.deliver' AND status='pending'")
        # Bring forward only the clock of the disposable worker jobs. The
        # transport, queue state machine and attempt counters remain real.
        wait_for(lambda: sql("SELECT count(*) FROM email_outbox WHERE status='sent'") == "2", 50)
        assert ids == {str(message["Message-ID"]) for message in relay.messages}
        for receipt in (first, second):
            assert any(all(value in msg.get_body(("plain",)).get_content() for value in (
                receipt["case_reference"], receipt["confirmed_at_display"],
                receipt["declaration"]["submitted_order_reference"])) for msg in relay.messages)
    print("Native retry preserved both statements, filing times and Message-IDs")
    attempts = relay.connections
    with server(directory, GELYAN_DEMO_MODE="true") as call:
        assert "CGV de test" not in call("terms")["text"]
        file(call, "DEMO")
        wait_for(lambda: sql("SELECT count(*) FROM email_outbox WHERE transport_code='capture' AND status='sent'") == "1")
        assert relay.connections == attempts
    print("Demo captured the receipt without opening SMTP")


class Admin:
    """Configuration through the real Admin API, with its session and anti-CSRF header."""

    def __init__(self, bind):
        self.base = "http://" + bind + "/api/admin/v1/"
        self.opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor())
        self("auth/login", dict(email="owner@example.org", password=ADMIN_PASSWORD))

    def __call__(self, path, body=None, method=None):
        request = urllib.request.Request(self.base + path, method=method,
            data=json.dumps(body).encode() if body is not None else None,
            headers={"Content-Type": "application/json", "X-Gelyan-Client": "rollout"})
        with self.opener.open(request, timeout=30) as response:
            raw = response.read()
            return json.loads(raw) if raw else None


@contextlib.contextmanager
def kulamail(bind):
    """The local API mock. Its callbacks go to the rehearsed server."""
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = str(sock.getsockname()[1])
    process = subprocess.Popen(["node", "e2e/support/kulamail-mock.mjs"], stdout=subprocess.DEVNULL,
                               env=dict(PATH=os.environ["PATH"], KULAMAIL_MOCK_PORT=port,
                                        KULAMAIL_MOCK_CALLBACK_ORIGIN="http://" + bind))
    origin = "http://127.0.0.1:" + port

    def state():
        with urllib.request.urlopen(origin + "/__state", timeout=5) as response:
            return json.load(response)

    def ready():
        try:
            return bool(state())
        except urllib.error.URLError:
            return False

    try:
        wait_for(ready)
        yield origin, state
    finally:
        process.terminate()
        process.wait(timeout=10)


def messages_to(state, recipient):
    return [message for message in state()["messages"] if message["to"] == recipient]


def delivery_state(recipient):
    return sql(f"""SELECT s.state FROM email_outbox e JOIN mail_delivery_states s ON s.email_id=e.id
        JOIN email_outbox_recipients r ON r.email_id=e.id
        WHERE r.recipient_email='{recipient}' ORDER BY e.created_at DESC LIMIT 1""")


WAITING = "SELECT count(*) FROM email_outbox WHERE status='pending' AND attempts > 0"


def script(name, database, copy="", refused=None):
    result = subprocess.run(["psql", "-X", url("migrator", database), "-v", "copy=" + copy, "-qAt", "-f",
                             Path(__file__).parent / name], capture_output=True, text=True)
    if refused:
        assert result.returncode != 0 and refused in result.stderr, result.stderr
    else:
        assert result.returncode == 0, result.stderr


def rehearse_kulamail(directory, relay):
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        bind = "127.0.0.1:" + str(sock.getsockname()[1])
    subprocess.run([BIN / "gelyan-cli", "--database-url", url("migrator"), "admin", "create", "--email",
                    "owner@example.org", "--role", "super_admin"], check=True, cwd=directory,
                   stdout=subprocess.DEVNULL, env={**os.environ, "GELYAN_ADMIN_PASSWORD": ADMIN_PASSWORD})
    smtp_connections = relay.connections
    choice = """INSERT INTO config_values(scope_type,module_id,path,value_json)
                VALUES ('global','core_mail','transport','"kulamail"')"""
    sql(choice)
    with server(directory, error="active KulaMail connection"):
        pass
    sql("DELETE FROM config_values WHERE module_id='core_mail' AND path='transport'")
    print("KulaMail selected without a tested connection blocks startup")
    with kulamail(bind) as (origin, state):
        with server(directory, bind=bind, GELYAN_PREPRODUCTION="true", GELYAN_COOKIE_SECURE="false",
                    GELYAN_KULAMAIL_TEST_ORIGIN=origin):
            admin = Admin(bind)
            base = "mail/kulamail/connections"
            # The second, closed shop belongs to another legal entity: it keeps SMTP.
            channel = sql("SELECT channel_id FROM stores WHERE is_active")
            select = dict(scope_type="channel", scope_id=channel, updates=[dict(module_id="core_mail", path="transport", value="kulamail")])
            try:
                admin("config/values", select, "PUT")
            except urllib.error.HTTPError as error:
                assert json.load(error)["type"] == "urn:gelyan:error:kulamail_not_ready"
            else:
                raise AssertionError("An untested KulaMail transport was saved")
            entity = sql("SELECT legal_entity_id FROM channels c JOIN stores s ON s.channel_id=c.id WHERE s.is_active")
            store = sql("SELECT id FROM stores WHERE is_active")
            connection = admin(base, dict(legal_entity_id=entity, mode="live", send_key="ml_live_mock_send"))
            path = f"{base}/{connection['id']}/"
            admin(path + "full-key", dict(key="ml_live_mock_full"), "PUT")
            admin(path + "webhook", dict(public_origin="https://shop.example.org"))
            tested = admin(path + "test", dict(store_id=store, recipient="control@example.invalid"))
            assert tested["last_test"]["outcome"] == "accepted"
            wait_for(lambda: admin("mail/kulamail")["connections"][0]["last_test"]["callback_at"])
            admin(path + "activate", {})
            admin("config/values", select, "PUT")
        print("Connection tested, signed callback verified, transport selected")
        options = dict(bind=bind, GELYAN_KULAMAIL_TEST_ORIGIN=origin)
        with server(directory, **options) as call:
            assert call("bootstrap")["native_withdrawal"]
            file(call, "KULA-1", "delivered@example.invalid")
            wait_for(lambda: delivery_state("delivered@example.invalid") == "delivered")
            file(call, "KULA-B", "bounced@example.invalid")
            wait_for(lambda: delivery_state("bounced@example.invalid") == "bounced")
            wait_for(lambda: "KulaMail reported a refused" in (Path(directory) / "server.log").read_text())
            file(call, "KULA-2", "silent@example.invalid")
            wait_for(lambda: delivery_state("silent@example.invalid") == "accepted")
            # Signed callback only: the lost answer is resolved without another request.
            file(call, "KULA-4", "unheard@example.invalid")
            wait_for(lambda: delivery_state("unheard@example.invalid") == "delivered")
            assert [len(m["posts"]) for m in messages_to(state, "unheard@example.invalid")] == [1]
            file(call, "KULA-3", "lost@example.invalid")
            wait_for(lambda: messages_to(state, "lost@example.invalid"))
        # The answer was lost and the server stopped: the same request is repeated, not a new one.
        sql("UPDATE async_jobs SET run_at=now(), locked_at=locked_at - interval '1 day' "
            "WHERE job_type='email.deliver' AND status IN ('pending','processing')")
        with server(directory, **options) as call:
            wait_for(lambda: delivery_state("lost@example.invalid") == "delivered", 40)
            (message,) = messages_to(state, "lost@example.invalid")
            assert len(message["posts"]) == 2 and len(set(message["posts"])) == 1
            # The first maintenance tick reminds the operator of the refused receipt.
            wait_for(lambda: "receipts need operator attention" in (Path(directory) / "server.log").read_text())
            log = (Path(directory) / "server.log").read_text()
            assert "refused the latest test of the sender" not in log
            assert "lost@example.invalid" not in log and "ml_live_mock" not in log and "whsec_" not in log
        print("Lost answer and restart repeated one identical request, left one provider message and no private value in the log")
        print("Refused receipt raised an immediate alert, then the periodic reminder")
        # A refused diagnostic test is reported, but the shop in service starts again.
        sql("INSERT INTO kulamail_sender_tests (connection_id, key_revision, sender_email, outcome, failure_code, finished_at) "
            "SELECT connection_id, key_revision, sender_email, 'refused', 'kulamail_domain_not_verified', now() "
            "FROM kulamail_sender_tests WHERE outcome='accepted' ORDER BY id DESC LIMIT 1")
        with server(directory, **options) as call:
            assert call("bootstrap")["native_withdrawal"]
            assert "refused the latest test of the sender" in (Path(directory) / "server.log").read_text()
        print("Refused diagnostic test was reported without blocking the restart")
        before = len(state()["calls"])
        with server(directory, GELYAN_DEMO_MODE="true", GELYAN_KULAMAIL_TEST_ORIGIN=origin) as call:
            file(call, "DEMO-KULA", "demo@example.invalid")
            wait_for(lambda: delivery_state("demo@example.invalid") == "captured")
        assert len(state()["calls"]) == before
        assert relay.connections == smtp_connections
    print("Demo never called KulaMail, and no message fell back to SMTP")

    # KulaMail is unreachable here: one receipt waits for its next attempt, as in a backup.
    with server(directory, **options) as call:
        file(call, "KULA-5", "delivered+backup@example.invalid")
        wait_for(lambda: sql(WAITING) == "1")
    sql("UPDATE async_jobs SET run_at=now(), status='pending', locked_at=NULL WHERE status IN ('pending','processing')")
    sql("UPDATE kulamail_deliveries SET next_check_at=now() WHERE next_check_at IS NOT NULL")
    copy = DB + "_copy"
    sql(f"CREATE DATABASE {copy} TEMPLATE {DB}", "postgres")
    try:
        with kulamail(bind) as (origin, state):
            def opened(database, **more):
                return server(directory, bind=bind, DATABASE_URL=url("app", database),
                              GELYAN_PRIVACY_DATABASE_URL=url("privacy", database),
                              GELYAN_KULAMAIL_TEST_ORIGIN=origin, **more)

            script("isolate-database-copy.sql", copy, DB, refused="not to the copy named")
            script("isolate-database-copy.sql", copy, copy)
            with opened(copy, GELYAN_PREPRODUCTION="true", GELYAN_COOKIE_SECURE="false"):
                script("isolate-database-copy.sql", copy, copy, refused="a Gelyan process uses this database")
                time.sleep(4)
            assert state()["calls"] == [] and relay.connections == smtp_connections
            print("Isolated copy called neither the provider nor a relay")
            script("hold-restored-mail.sql", DB)
            with opened(DB):
                wait_for(lambda: any(call.startswith("GET /v1/emails") for call in state()["calls"]))
                time.sleep(3)
            assert "POST /v1/emails" not in state()["calls"]
            assert sql("SELECT status FROM email_outbox WHERE failure_code='restored_from_backup'") == "failed"
            print("Restored shop followed its sent messages and sent nothing again before a decision")
    finally:
        sql(f"DROP DATABASE {copy}", "postgres")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--full-retry-window", action="store_true",
                        help="Recover on attempt 80 after checking every accelerated delay")
    args = parser.parse_args()
    sql("CREATE DATABASE " + DB, "postgres")
    try:
        with tempfile.TemporaryDirectory() as work, socketserver.TCPServer(("127.0.0.1", 0), Relay) as smtp:
            smtp.outage, smtp.connections, smtp.messages = True, 0, []
            threading.Thread(target=smtp.serve_forever, daemon=True).start()
            rehearse(work, smtp, args.full_retry_window)
            rehearse_kulamail(work, smtp)
    finally:
        sql("DROP DATABASE " + DB, "postgres")
