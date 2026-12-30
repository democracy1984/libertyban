use crate::config::Config;
use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
};
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

pub async fn init(config: &Config) -> SqlitePool {
    let options = SqliteConnectOptions::from_str(&config.db_url)
        .expect("Bad SQLITE_DB_URL")
        .create_if_missing(true);
    let pool = SqlitePoolOptions::new()
        .connect_with(options)
        .await
        .expect("Failed to open database");

    let admins_table: Option<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'admins'",
    )
    .fetch_optional(&pool)
    .await
    .expect("Failed to check database");

    if admins_table.is_some() {
        log::info!("Database already exists, not touching it");
    } else {
        create_new(&pool, config).await;
        log::info!("Database created");
    }
    pool
}

async fn create_new(pool: &SqlitePool, config: &Config) {
    sqlx::raw_sql(include_str!("../migrations/0001_init.sql"))
        .execute(pool)
        .await
        .expect("Failed to create tables");

    sqlx::query("INSERT INTO admins (chat_id, user_id, role) VALUES (?, ?, 'owner')")
        .bind(config.owner_chat)
        .bind(config.owner_id)
        .execute(pool)
        .await
        .expect("Failed to add owner");

    sqlx::query(
        "INSERT INTO chat_settings \
         (chat_id, required_votes, action_limit, action_period_hours, \
          vote_mute_limit, vote_mute_period_hours, vote_ttl_hours) \
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(config.owner_chat)
    .bind(config.required_votes)
    .bind(config.action_limit)
    .bind(config.action_period_hours)
    .bind(config.vote_mute_limit)
    .bind(config.vote_mute_period_hours)
    .bind(config.vote_ttl_hours)
    .execute(pool)
    .await
    .expect("Failed to add chat settings");
}

pub async fn get_role(
    pool: &SqlitePool,
    chat_id: i64,
    user_id: i64,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT role FROM admins WHERE chat_id = ? AND user_id = ?")
        .bind(chat_id)
        .bind(user_id)
        .fetch_optional(pool)
        .await
}

pub async fn add_admin(pool: &SqlitePool, chat_id: i64, user_id: i64) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "INSERT INTO admins (chat_id, user_id, role) VALUES (?, ?, 'admin') ON CONFLICT DO NOTHING",
    )
    .bind(chat_id)
    .bind(user_id)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn remove_admin(
    pool: &SqlitePool,
    chat_id: i64,
    user_id: i64,
) -> Result<bool, sqlx::Error> {
    let result =
        sqlx::query("DELETE FROM admins WHERE chat_id = ? AND user_id = ? AND role = 'admin'")
            .bind(chat_id)
            .bind(user_id)
            .execute(pool)
            .await?;
    Ok(result.rows_affected() > 0)
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("Clock is before 1970")
        .as_secs() as i64
}

pub async fn vote_mute_limit_reached(
    pool: &SqlitePool,
    chat_id: i64,
) -> Result<Option<(i64, i64)>, sqlx::Error> {
    let limits: Option<(i64, i64)> = sqlx::query_as(
        "SELECT vote_mute_limit, vote_mute_period_hours FROM chat_settings WHERE chat_id = ?",
    )
    .bind(chat_id)
    .fetch_optional(pool)
    .await?;
    let (limit, hours) = limits.unwrap_or((7, 24));

    let since = now() - hours * 3600;
    let muted: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM banned_users \
         WHERE chat_id = ? AND status = 'muted' AND banned_at > ?",
    )
    .bind(chat_id)
    .bind(since)
    .fetch_one(pool)
    .await?;

    Ok((muted >= limit).then_some((limit, hours)))
}

pub async fn get_limits(
    pool: &SqlitePool,
    chat_id: i64,
) -> Result<Option<(i64, i64)>, sqlx::Error> {
    sqlx::query_as("SELECT action_limit, action_period_hours FROM chat_settings WHERE chat_id = ?")
        .bind(chat_id)
        .fetch_optional(pool)
        .await
}

pub async fn count_bans_since(
    pool: &SqlitePool,
    chat_id: i64,
    admin_id: i64,
    since: i64,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM banned_users WHERE chat_id = ? AND banned_by = ? AND banned_at > ?",
    )
    .bind(chat_id)
    .bind(admin_id)
    .bind(since)
    .fetch_one(pool)
    .await
}

pub async fn punish_user(
    pool: &SqlitePool,
    chat_id: i64,
    user_id: i64,
    banned_by: Option<i64>,
    reason: Option<&str>,
    status: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT OR REPLACE INTO banned_users (chat_id, user_id, reason, status, banned_by, banned_at) \
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(chat_id)
    .bind(user_id)
    .bind(reason)
    .bind(status)
    .bind(banned_by)
    .bind(now())
    .execute(pool)
    .await?;

    sqlx::query(
        "UPDATE votes SET status = ? WHERE chat_id = ? AND target_user_id = ? AND status = 'active'",
    )
    .bind(status)
    .bind(chat_id)
    .bind(user_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn cancel_vote(pool: &SqlitePool, vote_id: i64) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE votes SET status = 'cancelled' WHERE id = ? AND status = 'active'")
        .bind(vote_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn unban_user(
    pool: &SqlitePool,
    chat_id: i64,
    user_id: i64,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query("DELETE FROM banned_users WHERE chat_id = ? AND user_id = ?")
        .bind(chat_id)
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn active_vote(
    pool: &SqlitePool,
    chat_id: i64,
    target_user_id: i64,
) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT id FROM votes WHERE chat_id = ? AND target_user_id = ? AND status = 'active'",
    )
    .bind(chat_id)
    .bind(target_user_id)
    .fetch_optional(pool)
    .await
}

pub async fn start_vote(
    pool: &SqlitePool,
    chat_id: i64,
    target_user_id: i64,
    starter_user_id: i64,
    reported_message_id: i64,
    reason: Option<&str>,
    first_vote: bool,
) -> Result<i64, sqlx::Error> {
    let now = now();
    let vote_id: i64 = sqlx::query_scalar(
        "INSERT INTO votes (chat_id, target_user_id, starter_user_id, reported_message_id, created_at) VALUES (?, ?, ?, ?, ?) RETURNING id",
    )
    .bind(chat_id)
    .bind(target_user_id)
    .bind(starter_user_id)
    .bind(reported_message_id)
    .bind(now)
    .fetch_one(pool)
    .await?;

    // Анонимный автор (от имени чата): голос за него не записываем
    if first_vote {
        sqlx::query(
            "INSERT INTO vote_users (vote_id, user_id, reason, created_at) VALUES (?, ?, ?, ?)",
        )
        .bind(vote_id)
        .bind(starter_user_id)
        .bind(reason)
        .bind(now)
        .execute(pool)
        .await?;
    }

    Ok(vote_id)
}

pub async fn add_vote(
    pool: &SqlitePool,
    vote_id: i64,
    user_id: i64,
    reason: Option<&str>,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "INSERT INTO vote_users (vote_id, user_id, reason, created_at) VALUES (?, ?, ?, ?) \
         ON CONFLICT DO NOTHING",
    )
    .bind(vote_id)
    .bind(user_id)
    .bind(reason)
    .bind(now())
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn vote_count(pool: &SqlitePool, vote_id: i64) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM vote_users vu \
         JOIN votes v ON v.id = vu.vote_id \
         LEFT JOIN chat_settings s ON s.chat_id = v.chat_id \
         WHERE vu.vote_id = ? \
           AND vu.created_at > ? - COALESCE(s.vote_ttl_hours, 36) * 3600",
    )
    .bind(vote_id)
    .bind(now())
    .fetch_one(pool)
    .await
}

pub async fn set_required_votes(
    pool: &SqlitePool,
    chat_id: i64,
    votes: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO chat_settings (chat_id, required_votes) VALUES (?, ?) \
         ON CONFLICT(chat_id) DO UPDATE SET required_votes = excluded.required_votes",
    )
    .bind(chat_id)
    .bind(votes)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn votes_reached(
    pool: &SqlitePool,
    chat_id: i64,
    required: i64,
) -> Result<Vec<(i64, i64, Option<i64>)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT v.id, v.target_user_id, v.reported_message_id \
         FROM votes v \
         JOIN vote_users vu ON vu.vote_id = v.id \
         WHERE v.chat_id = ? AND v.status = 'active' \
         GROUP BY v.id \
         HAVING COUNT(*) >= ?",
    )
    .bind(chat_id)
    .bind(required)
    .fetch_all(pool)
    .await
}

pub async fn required_votes(pool: &SqlitePool, chat_id: i64) -> Result<i64, sqlx::Error> {
    let votes: Option<i64> =
        sqlx::query_scalar("SELECT required_votes FROM chat_settings WHERE chat_id = ?")
            .bind(chat_id)
            .fetch_optional(pool)
            .await?;
    Ok(votes.unwrap_or(5))
}

pub async fn count_reports_since(
    pool: &SqlitePool,
    chat_id: i64,
    starter_user_id: i64,
    since: i64,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM votes WHERE chat_id = ? AND starter_user_id = ? AND created_at > ?",
    )
    .bind(chat_id)
    .bind(starter_user_id)
    .bind(since)
    .fetch_one(pool)
    .await
}

pub async fn set_vote_message(
    pool: &SqlitePool,
    vote_id: i64,
    message_id: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE votes SET message_id = ? WHERE id = ?")
        .bind(message_id)
        .bind(vote_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn vote_message(pool: &SqlitePool, vote_id: i64) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar("SELECT message_id FROM votes WHERE id = ?")
        .bind(vote_id)
        .fetch_one(pool)
        .await
}

pub async fn vote_info(
    pool: &SqlitePool,
    vote_id: i64,
) -> Result<Option<(i64, i64, Option<i64>, Option<i64>)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT chat_id, target_user_id, message_id, reported_message_id \
         FROM votes WHERE id = ? AND status = 'active'",
    )
    .bind(vote_id)
    .fetch_optional(pool)
    .await
}

pub async fn vote_reasons(pool: &SqlitePool, vote_id: i64) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT vu.reason FROM vote_users vu \
         JOIN votes v ON v.id = vu.vote_id \
         LEFT JOIN chat_settings s ON s.chat_id = v.chat_id \
         WHERE vu.vote_id = ? AND vu.reason IS NOT NULL \
           AND vu.created_at > ? - COALESCE(s.vote_ttl_hours, 36) * 3600 \
         ORDER BY vu.rowid",
    )
    .bind(vote_id)
    .bind(now())
    .fetch_all(pool)
    .await
}
