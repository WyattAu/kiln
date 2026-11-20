//! Keel persistence (compliance matrix, gate decisions, landed-cost
//! quotes). Backs the keel-compliance and keel-landed-cost domain
//! crates so the evidence log and quotes survive restarts.

use chrono::{DateTime, Utc};
use sqlx::postgres::PgPool;
use uuid::Uuid;

// ── Matrix entries ─────────────────────────────────────────────

#[derive(Debug, Clone, sqlx::FromRow, serde::Serialize)]
pub struct KeelMatrixEntryRow {
    pub id: Uuid,
    pub hs_prefix: String,
    pub lane: String,
    pub required_docs: serde_json::Value,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, sqlx::FromRow, serde::Serialize)]
pub struct KeelGateDecisionRow {
    pub id: Uuid,
    pub merchant_id: String,
    pub hs_code: String,
    pub lane: String,
    pub outcome: String,
    pub missing_docs: Option<serde_json::Value>,
    pub provided_docs: Option<serde_json::Value>,
    pub decided_at: DateTime<Utc>,
}

#[derive(Debug, sqlx::FromRow, serde::Serialize)]
pub struct KeelQuoteRow {
    pub id: Uuid,
    pub hs_code: String,
    pub origin: String,
    pub units: i64,
    pub unit_fob_minor: i64,
    pub freight_minor: i64,
    pub insurance_bp: i32,
    pub brokerage_minor: i64,
    pub haulage_minor: i64,
    pub duty_rate_bp: i32,
    pub schedule_label: String,
    pub goods_minor: i64,
    pub duty_minor: i64,
    pub insurance_minor: i64,
    pub total_minor: i64,
    pub per_unit_minor: i64,
    pub markup_over_fob_bp: i64,
    pub quoted_at: DateTime<Utc>,
}

pub struct KeelRepo {
    pool: PgPool,
}

impl KeelRepo {
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    // ── Matrix entries ─────────────────────────────────────

    pub async fn upsert_matrix_entry(
        &self,
        hs_prefix: &str,
        lane: &str,
        required_docs: serde_json::Value,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r"INSERT INTO keel_matrix_entries (hs_prefix, lane, required_docs)
                    VALUES ($1, $2, $3)
               ON CONFLICT (hs_prefix, lane)
               DO UPDATE SET required_docs = EXCLUDED.required_docs",
        )
        .bind(hs_prefix)
        .bind(lane)
        .bind(&required_docs)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn list_matrix_entries(&self) -> Result<Vec<KeelMatrixEntryRow>, sqlx::Error> {
        sqlx::query_as::<_, KeelMatrixEntryRow>(
            r"SELECT id, hs_prefix, lane, required_docs, created_at
                 FROM keel_matrix_entries ORDER BY hs_prefix, lane",
        )
        .fetch_all(&self.pool)
        .await
    }

    /// Longest-prefix-wins requirements for (hs_code, lane), matching
    /// keel-compliance matrix semantics. Returns the required-docs JSON
    /// array (as string codes) when a matrix entry covers the code.
    pub async fn get_matrix_requirements(
        &self,
        hs_code: &str,
        lane: &str,
    ) -> Result<Option<serde_json::Value>, sqlx::Error> {
        let row: Option<(serde_json::Value,)> = sqlx::query_as(
            r"SELECT required_docs FROM keel_matrix_entries
                WHERE lane = $2 AND $1 LIKE hs_prefix || '%'
                ORDER BY length(hs_prefix) DESC LIMIT 1",
        )
        .bind(hs_code)
        .bind(lane)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|(v,)| v))
    }

    // ── Gate decisions ─────────────────────────────────────

    /// Insert a gate decision (evidence log) and return its id for
    /// audit-trail linking (e.g. from a gate-enforced PO).
    pub async fn insert_gate_decision(
        &self,
        merchant_id: &str,
        hs_code: &str,
        lane: &str,
        outcome: &str,
        missing_docs: Option<serde_json::Value>,
        provided_docs: Option<serde_json::Value>,
    ) -> Result<Uuid, sqlx::Error> {
        let (id,): (Uuid,) = sqlx::query_as(
            r"INSERT INTO keel_gate_decisions
                    (merchant_id, hs_code, lane, outcome, missing_docs, provided_docs)
                    VALUES ($1, $2, $3, $4, $5, $6)
               RETURNING id",
        )
        .bind(merchant_id)
        .bind(hs_code)
        .bind(lane)
        .bind(outcome)
        .bind(missing_docs)
        .bind(provided_docs)
        .fetch_one(&self.pool)
        .await?;
        Ok(id)
    }

    pub async fn list_gate_decisions(
        &self,
        merchant_id: &str,
        limit: i64,
    ) -> Result<Vec<KeelGateDecisionRow>, sqlx::Error> {
        sqlx::query_as::<_, KeelGateDecisionRow>(
            r"SELECT id, merchant_id, hs_code, lane, outcome, missing_docs,
                      provided_docs, decided_at
                 FROM keel_gate_decisions
                WHERE merchant_id = $1
                ORDER BY decided_at DESC LIMIT $2",
        )
        .bind(merchant_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
    }

    // ── Quotes ─────────────────────────────────────────────

    pub async fn insert_quote(&self, q: &KeelQuoteRow) -> Result<Uuid, sqlx::Error> {
        let (id,): (Uuid,) = sqlx::query_as(
            r"INSERT INTO keel_quotes
                    (hs_code, origin, units, unit_fob_minor, freight_minor,
                     insurance_bp, brokerage_minor, haulage_minor,
                     duty_rate_bp, schedule_label, goods_minor, duty_minor,
                     insurance_minor, total_minor, per_unit_minor,
                     markup_over_fob_bp)
               VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16)
               RETURNING id",
        )
        .bind(&q.hs_code)
        .bind(&q.origin)
        .bind(q.units)
        .bind(q.unit_fob_minor)
        .bind(q.freight_minor)
        .bind(q.insurance_bp)
        .bind(q.brokerage_minor)
        .bind(q.haulage_minor)
        .bind(q.duty_rate_bp)
        .bind(&q.schedule_label)
        .bind(q.goods_minor)
        .bind(q.duty_minor)
        .bind(q.insurance_minor)
        .bind(q.total_minor)
        .bind(q.per_unit_minor)
        .bind(q.markup_over_fob_bp)
        .fetch_one(&self.pool)
        .await?;
        Ok(id)
    }

    /// Load one saved quote (for quote→PO composition).
    pub async fn get_quote(&self, id: Uuid) -> Result<Option<KeelQuoteRow>, sqlx::Error> {
        sqlx::query_as::<_, KeelQuoteRow>(
            r"SELECT id, hs_code, origin, units, unit_fob_minor, freight_minor,
                      insurance_bp, brokerage_minor, haulage_minor,
                      duty_rate_bp, schedule_label, goods_minor, duty_minor,
                      insurance_minor, total_minor, per_unit_minor,
                      markup_over_fob_bp, quoted_at
                 FROM keel_quotes WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn list_quotes(&self, limit: i64) -> Result<Vec<KeelQuoteRow>, sqlx::Error> {        sqlx::query_as::<_, KeelQuoteRow>(
            r"SELECT id, hs_code, origin, units, unit_fob_minor, freight_minor,
                      insurance_bp, brokerage_minor, haulage_minor,
                      duty_rate_bp, schedule_label, goods_minor, duty_minor,
                      insurance_minor, total_minor, per_unit_minor,
                      markup_over_fob_bp, quoted_at
                 FROM keel_quotes ORDER BY quoted_at DESC LIMIT $1",
        )
        .bind(limit)
        .fetch_all(&self.pool)
        .await
    }

    // ── POs ─────────────────────────────────────────────────

    /// Insert a PO that has already passed the compliance gate. The
    /// passing gate decision is linked for the audit trail.
    pub async fn insert_po(&self, po: &KeelPoRow) -> Result<Uuid, sqlx::Error> {
        let (id,): (Uuid,) = sqlx::query_as(
            r"INSERT INTO keel_pos
                    (merchant_id, po_number, hs_code, lane, units,
                     unit_fob_minor, gate_decision_id, status)
               VALUES ($1,$2,$3,$4,$5,$6,$7,$8)
               ON CONFLICT (po_number) DO UPDATE SET status = EXCLUDED.status
               RETURNING id",
        )
        .bind(&po.merchant_id)
        .bind(&po.po_number)
        .bind(&po.hs_code)
        .bind(&po.lane)
        .bind(po.units)
        .bind(po.unit_fob_minor)
        .bind(po.gate_decision_id)
        .bind(&po.status)
        .fetch_one(&self.pool)
        .await?;
        Ok(id)
    }

    /// List POs, newest first. `None` lists all merchants (admin
    /// console); `Some(m)` scopes to one merchant.
    pub async fn list_pos(
        &self,
        merchant_id: Option<&str>,
        limit: i64,
    ) -> Result<Vec<KeelPoRow>, sqlx::Error> {
        match merchant_id {
            Some(m) => {
                sqlx::query_as::<_, KeelPoRow>(
                    r"SELECT id, merchant_id, po_number, hs_code, lane, units,
                              unit_fob_minor, gate_decision_id, status, created_at
                         FROM keel_pos WHERE merchant_id = $1
                        ORDER BY created_at DESC LIMIT $2",
                )
                .bind(m)
                .bind(limit)
                .fetch_all(&self.pool)
                .await
            }
            None => {
                sqlx::query_as::<_, KeelPoRow>(
                    r"SELECT id, merchant_id, po_number, hs_code, lane, units,
                              unit_fob_minor, gate_decision_id, status, created_at
                         FROM keel_pos
                        ORDER BY created_at DESC LIMIT $1",
                )
                .bind(limit)
                .fetch_all(&self.pool)
                .await
            }
        }
    }
}

/// A purchase order row (gate-enforced at the API boundary).
#[derive(Debug, Clone, sqlx::FromRow, serde::Serialize)]
pub struct KeelPoRow {
    pub id: Uuid,
    pub merchant_id: String,
    pub po_number: String,
    pub hs_code: String,
    pub lane: String,
    pub units: i64,
    pub unit_fob_minor: i64,
    pub gate_decision_id: Option<Uuid>,
    pub status: String,
    pub created_at: DateTime<Utc>,
}
