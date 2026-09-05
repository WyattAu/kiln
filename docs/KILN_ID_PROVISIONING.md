# Kiln ID — Identity Database Provisioning

Kiln ID (`crates/ecom-identity`, binary `kiln-id`) requires a **dedicated
Postgres database**. It must never share a brand's business database.

## 1. Create the Supabase project

1. <https://supabase.com/dashboard> → **New project**
2. Name: `kiln-id`
3. Region: **eu-west-2 (London)** — same as the homebite project for latency
4. Database password: generate a strong one, store it in the password
   manager (needed below)
5. Wait for provisioning (~2 min)

## 2. Collect connection strings

Project → **Connect** → copy both:

| Purpose | Port | Used by |
|---|---|---|
| Session pooler (migrations, admin) | `5432` | `kiln-id` boot (migrations + runtime pool) |
| Transaction pooler (serverless) | `6543` | not needed for kiln-id |

Format:

```
postgresql://postgres.<project-ref>:<PASSWORD>@aws-0-eu-west-2.pooler.supabase.com:5432/postgres
```

URL-encode the password (`&` → `%26`, `#` → `%23`, `@` → `%40`).

## 3. `kiln-id` environment (for its own Render service, later)

```env
IDENTITY_DATABASE_URL=postgresql://postgres.<ref>:<enc-password>@aws-0-eu-west-2.pooler.supabase.com:5432/postgres
IDENTITY_PUBLIC_BASE_URL=https://id.kiln.dev        # issuer URL — pick the domain when deploying
IDENTITY_JWT_SECRET=<openssl rand -base64 48>
MFA_SECRET=<openssl rand -base64 32>                # AES-256-GCM envelope for TOTP payloads
KILN_ID_PORT=4100
```

Secrets are generated at deploy time — never store them in this repo.

## 4. Smoke check (local, before any deploy)

```bash
cd crates/ecom-identity
IDENTITY_DATABASE_URL="<session-pooler-url>" \
IDENTITY_JWT_SECRET="$(openssl rand -base64 48)" \
KILN_ID_PORT=4199 \
cargo run --bin kiln-id
# → expect: "identity schema converged", then:
curl -s http://127.0.0.1:4199/health
# → {"status":"ok","database":"connected","service":"kiln-id"}
# Tables created: id_users, id_sessions, id_mfa_factors,
#                 id_login_attempts, id_audit, id_oauth_clients, id_oauth_codes
```

## 5. What NOT to do

- Do not point `IDENTITY_DATABASE_URL` at a brand database (homebite/KP)
- Do not reuse a brand's `JWT_SECRET`/`MFA_SECRET` values — Kiln ID is a
  separate security domain
- Do not run brand business migrations against the identity database
