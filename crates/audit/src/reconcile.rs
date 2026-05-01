use crate::AuditPool;

pub async fn update_actual_cost(pool: &AuditPool, request_id: &str, cents: i64) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE spend_events SET actual_cost_cents = ? WHERE request_id = ?")
        .bind(cents)
        .bind(request_id)
        .execute(pool)
        .await?;
    Ok(())
}
