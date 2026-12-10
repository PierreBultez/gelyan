# P1.3 specification review

Run these checks at the repository root on the specification branch. The first four review the documents and need only Git and ripgrep. The last exercises the existing application on disposable services. No P1.3 endpoint is delivered by this PR.

## 1. Check the scope

```bash
git diff --exit-code e8bd997 HEAD -- crates apps packages scripts Cargo.toml Cargo.lock openapi.json package.json package-lock.json .env.example
```

The command should exit 0 without output. Application code, migrations, runtime configuration, dependency manifests and generated clients match the planning baseline.

## 2. Check the evidence

```bash
rg -n 'Adobe Commerce only|755e34dd|D221-5|L123-22|D213-1 and D213-2' docs/research/p1-3-magento.md sources.md
```

The results identify the versioned public declarations, the two commercial-only features (returns authorisations and order archiving), the French withdrawal article and both retention regimes. Open one pinned source link to verify the observation. The [comparison](../research/p1-3-magento.md) is for the owner. The [specification](../specs/withdrawal-privacy-and-transactional-emails.md) is the independent coding handoff.

## 3. Follow the three customer journeys

```bash
rg -n '^## [1-6]\. |^\| (E[12]|W[12]|G[12]|L[12]) \|' docs/specs/withdrawal-privacy-and-transactional-emails.md
```

Expect six sections and eight acceptance cases. Walk through a guest submitting the wrong reference (W1), a verified shopper erasing a profile with a retained invoice (G1/G2), and a failed mail handoff (E1/E2). In order, the expected outcomes are a dated receipt, restricted access until the applicable deadline, and a recoverable delivery without a repeated business action. These are future implementation tests.

## 4. Check the work left

```bash
rg -n '^### P1\.3 delivery plan|^\| \*\*P1\.3[a-e] ' docs/05-roadmap-and-sprints.md
rg 'data-id="p1-3' docs/roadmap-poster.html
```

Expect five sprint rows with dependencies and exit tests. On the poster, only `p1-3-spec` has the HTML `checked` attribute. None of P1.3a–e is marked delivered. Guest-tracking and reset mail activation is assigned to P1.4.

## Retest after fix

Verify the KulaMail connector plan with the following command.

```bash
rg -n '^## [1-5]\. |^\| K[1-4] ·|SMTP personnalisé|email.delivered|email.bounced|SMTP is the default' docs/specs/kulamail-integration.md
```

Expect five sections and cases K1–K4. Check that SMTP stays the default and the optional connector distinguishes acceptance, delay, delivery and rejection. Confirm that acceptance requires a signed callback test and a controlled mailbox test using synthetic data. These are implementation acceptance cases.

## 5. Reproduce the repository gate

Use the [native development prerequisites](../development-setup.md), PostgreSQL 18 tools (including `pg_config`), Meilisearch CE, system Chrome and the [Factur-X prerequisites](sprint-p1-2b.md#1-prerequisites-and-full-verification). Run as a non-root user. The block starts a fresh local cluster on 55453 and search on 17753. The existing E2E harness also needs its usual local ports free. Both services stop on exit. The temporary directory printed by the command contains the log and disposable data.

```bash
bash <<'BASH'
set -euo pipefail
scratch=$(mktemp -d /tmp/gelyan-p13-check.XXXXXX)
pgbin=$(pg_config --bindir)
mkdir "$scratch/socket"
"$pgbin/initdb" -D "$scratch/pg" -U postgres --auth-local=trust --auth-host=scram-sha-256 --locale=C --encoding=UTF8 > "$scratch/init.log"
"$pgbin/pg_ctl" -D "$scratch/pg" -l "$scratch/pg.log" -o "-h 127.0.0.1 -p 55453 -k $scratch/socket" -w start
search_pid=''
cleanup() {
  if [[ -n "$search_pid" ]]; then kill "$search_pid" 2>/dev/null || true; wait "$search_pid" 2>/dev/null || true; fi
  "$pgbin/pg_ctl" -D "$scratch/pg" -m fast -w stop >/dev/null
}
trap cleanup EXIT
psql -h "$scratch/socket" -p 55453 -U postgres -d postgres -v ON_ERROR_STOP=1 -f scripts/provision-postgres-dev.sql > "$scratch/roles.log"
meilisearch --http-addr 127.0.0.1:17753 --master-key gelyan_spec_only_local_ephemeral_key --env development --db-path "$scratch/search" --no-analytics > "$scratch/search.log" 2>&1 &
search_pid=$!
for i in $(seq 1 50); do
  if curl -fsS http://127.0.0.1:17753/health > /dev/null 2>&1; then break; fi
  sleep .2
done
curl -fsS http://127.0.0.1:17753/health
printf '\nVerification log: %s/check-all.log\n' "$scratch"
DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:55453/gelyan GELYAN_DEV_PG=127.0.0.1:55453 E2E_DB=gelyan_spec_e2e MEILISEARCH_URL=http://127.0.0.1:17753 MEILISEARCH_API_KEY=gelyan_spec_only_local_ephemeral_key ./scripts/check-all.sh > "$scratch/check-all.log" 2>&1
tail -n 1 "$scratch/check-all.log"
BASH
```

The last line should read `ALL DEFINITION-OF-DONE CHECKS PASSED.` On the planning baseline, 62 Playwright scenarios passed, as did the SQLx tests, live search, Orval and Angular checks, SSR/axe checks and all five Factur-X fixtures. Cargo-deny reported existing non-blocking warnings for the yanked 1.0.229 versions of `serde`, `serde_core` and `serde_derive`. The specification changes no dependencies. These results validate the existing store.
