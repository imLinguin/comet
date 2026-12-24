use crate::api::gog::achievements::Achievement;
use crate::api::gog::leaderboards::LeaderboardDefinition;
use crate::api::gog::stats::{FieldValue, Stat, saturate_i64_to_protocol_i32};
use crate::api::handlers::context::HandlerContext;
use crate::api::structs::{AchievementData, DataSource};
use crate::paths;
use log::info;
use sqlx::sqlite::SqliteRow;
use sqlx::{Acquire, Error, Row, SqlitePool};

pub const SETUP_QUERY: &str = r#"
CREATE TABLE IF NOT EXISTS `leaderboard` (`id` INTEGER PRIMARY KEY NOT NULL,`key` TEXT UNIQUE NOT NULL,`name` TEXT NOT NULL,`sort_method` TEXT CHECK ( sort_method IN ( 'SORT_METHOD_ASCENDING', 'SORT_METHOD_DESCENDING' ) ) NOT NULL,`display_type` TEXT CHECK ( display_type IN ( 'DISPLAY_TYPE_NUMERIC', 'DISPLAY_TYPE_TIME_SECONDS', 'DISPLAY_TYPE_TIME_MILLISECONDS' ) ) NOT NULL,`score` INTEGER NOT NULL DEFAULT 0,`rank` INTEGER NOT NULL DEFAULT 0,`force_update` INTEGER CHECK ( force_update IN ( 0, 1 ) ) NOT NULL DEFAULT 0,`changed` INTEGER CHECK ( changed IN ( 0, 1 ) ) NOT NULL, entry_total_count INTEGER NOT NULL DEFAULT 0, details TEXT NOT NULL DEFAULT "");
CREATE TABLE IF NOT EXISTS `achievement` (`id` INTEGER PRIMARY KEY NOT NULL,`key` TEXT UNIQUE NOT NULL,`name` TEXT NOT NULL,`description` TEXT NOT NULL,`visible_while_locked` INTEGER CHECK ( visible_while_locked IN ( 0, 1 ) ) NOT NULL,`unlock_time` TEXT,`image_url_locked` TEXT NOT NULL,`image_url_unlocked` TEXT NOT NULL,`changed` INTEGER CHECK ( changed IN ( 0, 1 ) ) NOT NULL, rarity REAL NOT NULL DEFAULT 0.0, rarity_level_description TEXT NOT NULL DEFAULT "", rarity_level_slug TEXT NOT NULL DEFAULT "");
CREATE TABLE IF NOT EXISTS `statistic` (`id` INTEGER PRIMARY KEY NOT NULL,`key` TEXT UNIQUE NOT NULL,`type` TEXT CHECK ( type IN ( 'INT', 'FLOAT', 'AVGRATE' ) ) NOT NULL,`increment_only` INTEGER CHECK ( increment_only IN ( 0, 1 ) ) NOT NULL,`changed` INTEGER CHECK ( changed IN ( 0, 1 ) ) NOT NULL);
CREATE INDEX IF NOT EXISTS `is_leaderboard_score_changed` on leaderboard (changed);
CREATE INDEX IF NOT EXISTS `is_achievement_changed` ON achievement (changed);
CREATE INDEX IF NOT EXISTS `is_statistic_changed` ON statistic (changed);
CREATE TABLE IF NOT EXISTS `game_info` (`time_played` INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS `int_statistic` (`id` INTEGER REFERENCES statistic ( id ) NOT NULL UNIQUE,`value` INTEGER NOT NULL DEFAULT 0,`default_value` INTEGER NOT NULL DEFAULT 0,`min_value` INTEGER,`max_value` INTEGER,`max_change` INTEGER);
CREATE TABLE IF NOT EXISTS `float_statistic` (`id` INTEGER REFERENCES statistic ( id ) NOT NULL UNIQUE,`value` REAL NOT NULL DEFAULT 0,`default_value` REAL NOT NULL DEFAULT 0,`min_value` REAL,`max_value` REAL,`max_change` REAL,`window` REAL DEFAULT NULL);
CREATE TABLE IF NOT EXISTS `database_info` (`key` TEXT PRIMARY KEY NOT NULL,`value` TEXT NOT NULL);
"#;

fn protocol_i32_from_row(row: &SqliteRow, column: &str) -> Result<i32, Error> {
    let value: i64 = row.try_get(column)?;
    let saturated = saturate_i64_to_protocol_i32(value);
    if i64::from(saturated) != value {
        log::warn!(
            "Saturating database integer statistic column {column} value {value} to {saturated} to fit GOG Galaxy int32 protocol"
        );
    }
    Ok(saturated)
}

fn optional_protocol_i32_from_row(row: &SqliteRow, column: &str) -> Result<Option<i32>, Error> {
    let value: Option<i64> = row.try_get(column)?;
    Ok(value.map(|raw| {
        let saturated = saturate_i64_to_protocol_i32(raw);
        if i64::from(saturated) != raw {
            log::warn!(
                "Saturating database integer statistic column {column} value {raw} to {saturated} to fit GOG Galaxy int32 protocol"
            );
        }
        saturated
    }))
}

pub async fn setup_connection(client_id: &str, user_id: &str) -> Result<SqlitePool, Error> {
    let databases_path = paths::GAMEPLAY_STORAGE.join(client_id).join(user_id);
    let database_file = databases_path.join("gameplay.db");
    if !databases_path.exists() {
        let _ = tokio::fs::create_dir_all(&databases_path).await;
    }

    if !database_file.exists() {
        let _ = tokio::fs::File::create(&database_file).await;
    }

    info!("Setting up database at {:?}", database_file);
    let url = String::from("sqlite:") + database_file.to_str().unwrap();

    SqlitePool::connect(&url).await
}

pub async fn has_statistics(database: &SqlitePool) -> bool {
    let connection = database.acquire().await;
    if connection.is_err() {
        return false;
    }
    let mut connection = connection.unwrap();
    let res = sqlx::query("SELECT * FROM database_info WHERE key='stats_retrieved'")
        .fetch_one(&mut *connection)
        .await;

    match res {
        Ok(result) => {
            let value = result
                .try_get("value")
                .unwrap_or("0")
                .parse::<u8>()
                .unwrap();
            !result.is_empty() && value != 0
        }
        Err(_) => false,
    }
}

pub async fn get_statistics(
    context: &HandlerContext,
    only_changed: bool,
) -> Result<DataSource<Vec<Stat>>, Error> {
    let database = context.db_connection().await;
    load_statistics(&database, only_changed).await
}

async fn load_statistics(
    database: &SqlitePool,
    only_changed: bool,
) -> Result<DataSource<Vec<Stat>>, Error> {
    let mut connection = database.acquire().await?;
    let mut stats: Vec<Stat> = Vec::new();
    let int_stats = sqlx::query(
        "SELECT s.id, s.key, s.increment_only,
        i.value, i.default_value, i.min_value, i.max_value, i.max_change
        FROM int_statistic AS i
        JOIN statistic AS s
        ON s.id = i.id
        WHERE ($1=0 OR s.changed=1)",
    )
    .bind(only_changed as u8)
    .fetch_all(&mut *connection)
    .await?;
    let float_stats = sqlx::query(
        r#"SELECT s.id, s.key, s.type, s.increment_only,
        f.value, f.default_value, f.min_value, f.max_value, f.max_change, f.window
        FROM float_statistic AS f
        JOIN statistic AS s
        ON s.id = f.id
        WHERE ($1=0 OR s.changed=1)"#,
    )
    .bind(only_changed as u8)
    .fetch_all(&mut *connection)
    .await?;

    for int_stat in int_stats {
        let id: i64 = int_stat.try_get("id")?;
        let key: String = int_stat.try_get("key")?;
        let increment_only: u8 = int_stat.try_get("increment_only")?;
        let values = FieldValue::Int {
            value: protocol_i32_from_row(&int_stat, "value")?,
            default_value: Some(protocol_i32_from_row(&int_stat, "default_value")?),
            min_value: optional_protocol_i32_from_row(&int_stat, "min_value")?,
            max_value: optional_protocol_i32_from_row(&int_stat, "max_value")?,
            max_change: optional_protocol_i32_from_row(&int_stat, "max_change")?,
        };
        let new_stat = Stat::new(id.to_string(), key, None, increment_only == 1, values);
        stats.push(new_stat)
    }

    for float_stat in float_stats {
        let id: i64 = float_stat.try_get("id").unwrap();
        let key: String = float_stat.try_get("key").unwrap();
        let increment_only: u8 = float_stat.try_get("increment_only").unwrap();
        let window: Option<f64> = float_stat.try_get("window").unwrap();
        let value_type: String = float_stat.try_get("type").unwrap();
        let values: FieldValue = match value_type.as_str() {
            "FLOAT" => FieldValue::Float {
                value: float_stat.try_get("value").unwrap(),
                default_value: float_stat.try_get("default_value").unwrap(),
                min_value: float_stat.try_get("min_value").unwrap(),
                max_value: float_stat.try_get("max_value").unwrap(),
                max_change: float_stat.try_get("max_change").unwrap(),
            },
            "AVGRATE" => FieldValue::Avgrate {
                value: float_stat.try_get("value").unwrap(),
                default_value: float_stat.try_get("default_value").unwrap(),
                min_value: float_stat.try_get("min_value").unwrap(),
                max_value: float_stat.try_get("max_value").unwrap(),
                max_change: float_stat.try_get("max_change").unwrap(),
            },
            _ => panic!("Unsupported value type"),
        };
        let new_stat = Stat::new(id.to_string(), key, window, increment_only == 1, values);
        stats.push(new_stat)
    }

    Ok(DataSource::Local(stats))
}

pub async fn set_statistics(database: SqlitePool, stats: &Vec<Stat>) -> Result<(), Error> {
    let mut connection = database.acquire().await?;
    let mut transaction = connection.begin().await?;

    for stat in stats {
        let stat_id = stat.stat_id().parse::<i64>().unwrap();
        let stat_type = match stat.values() {
            FieldValue::Int { .. } => "INT",
            FieldValue::Float { .. } => "FLOAT",
            FieldValue::Avgrate { .. } => "AVGRATE",
        };
        sqlx::query(
            "INSERT INTO statistic VALUES ($1, $2, $3, $4, 0) ON CONFLICT(id)
            DO UPDATE SET key=excluded.key, type=excluded.type, increment_only=excluded.increment_only",
        )
        .bind(stat_id)
        .bind(stat.stat_key())
        .bind(stat_type)
        .bind(stat.increment_only().to_owned() as u8)
        .execute(&mut *transaction)
        .await?;

        match stat.values() {
            FieldValue::Int {
                value,
                default_value,
                max_value,
                min_value,
                max_change,
            } => {
                log::debug!("Inserting int");
                sqlx::query(
                    "INSERT INTO int_statistic VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (id)
                    DO UPDATE SET value=excluded.value, default_value=excluded.default_value,
                    min_value=excluded.min_value, max_change=excluded.max_change 
                    WHERE int_statistic.id NOT IN (SELECT id FROM statistic WHERE changed=1)",
                )
                .bind(stat_id)
                .bind(value)
                .bind(default_value.unwrap_or_else(|| 0))
                .bind(min_value)
                .bind(max_value)
                .bind(max_change)
                .execute(&mut *transaction)
                .await?;
            }

            FieldValue::Float {
                value,
                default_value,
                min_value,
                max_value,
                max_change,
            }
            | FieldValue::Avgrate {
                value,
                default_value,
                min_value,
                max_value,
                max_change,
            } => {
                log::debug!("Inserting float");
                sqlx::query(
                    "INSERT INTO float_statistic VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT (id)
                    DO UPDATE SET value=excluded.value, default_value=excluded.default_value,
                    min_value=excluded.min_value, max_change=excluded.max_change, window=excluded.window
                    WHERE float_statistic.id NOT IN (SELECT id FROM statistic WHERE changed=1)",
                )
                .bind(stat_id)
                .bind(value)
                .bind(default_value.unwrap_or_else(|| 0.0))
                .bind(min_value)
                .bind(max_value)
                .bind(max_change)
                .bind(stat.window())
                .execute(&mut *transaction)
                .await?;
            }
        }
    }

    let _ = sqlx::query("INSERT INTO database_info VALUES ('stats_retrieved', '1')")
        .execute(&mut *transaction)
        .await;

    let _ = sqlx::query("UPDATE database_info SET value='1' WHERE key='stats_retrieved'")
        .execute(&mut *transaction)
        .await;

    transaction.commit().await?;
    Ok(())
}

pub async fn set_stat_float(
    context: &HandlerContext,
    stat_id: i64,
    value: f32,
) -> Result<(), Error> {
    let database = context.db_connection().await;
    let mut connection = database.acquire().await?;

    sqlx::query("UPDATE float_statistic SET value=$1 WHERE id=$2; UPDATE statistic SET changed=1 WHERE id=$2;")
        .bind(value)
        .bind(stat_id)
        .execute(&mut *connection)
        .await?;

    Ok(())
}
pub async fn set_stat_int(context: &HandlerContext, stat_id: i64, value: i32) -> Result<(), Error> {
    let database = context.db_connection().await;
    let mut connection = database.acquire().await?;

    sqlx::query("UPDATE int_statistic SET value=$1 WHERE id=$2; UPDATE statistic SET changed=1 WHERE id=$2;")
        .bind(value)
        .bind(stat_id)
        .execute(&mut *connection)
        .await?;

    Ok(())
}

pub async fn get_stat_key(context: &HandlerContext, stat_id: i64) -> Result<String, Error> {
    let database = context.db_connection().await;
    let mut connection = database.acquire().await?;
    let row = sqlx::query("SELECT key FROM statistic WHERE id=$1;")
        .bind(stat_id)
        .fetch_one(&mut *connection)
        .await?;
    row.try_get(0)
}

pub async fn reset_stats(context: &HandlerContext) -> Result<(), Error> {
    let database = context.db_connection().await;
    let mut connection = database.acquire().await?;

    sqlx::query("UPDATE float_statistic SET value=default_value; UPDATE int_statistic SET value=default_value; UPDATE statistic SET changed=0")
        .execute(&mut *connection)
        .await?;

    Ok(())
}

pub async fn has_achievements(database: &SqlitePool) -> bool {
    let connection = database.acquire().await;
    if connection.is_err() {
        return false;
    }
    let mut connection = connection.unwrap();
    let res = sqlx::query("SELECT * FROM database_info WHERE key='achievements_retrieved'")
        .fetch_one(&mut *connection)
        .await;

    match res {
        Ok(result) => {
            let value = result
                .try_get("value")
                .unwrap_or("0")
                .parse::<u8>()
                .unwrap();
            !result.is_empty() && value != 0
        }
        Err(_) => false,
    }
}

fn achievement_from_database_row(row: SqliteRow) -> Achievement {
    let visible: u8 = row.try_get("visible_while_locked").unwrap();
    let achievement_id: i64 = row.try_get("id").unwrap();
    Achievement::new(
        achievement_id.to_string(),
        row.try_get("key").unwrap(),
        row.try_get("name").unwrap(),
        row.try_get("description").unwrap(),
        row.try_get("image_url_locked").unwrap(),
        row.try_get("image_url_unlocked").unwrap(),
        visible == 1,
        row.try_get("unlock_time").unwrap(),
        row.try_get("rarity").unwrap(),
        row.try_get("rarity_level_description").unwrap(),
        row.try_get("rarity_level_slug").unwrap(),
    )
}

pub async fn get_achievements(
    context: &HandlerContext,
    only_changed: bool,
) -> Result<DataSource<AchievementData>, Error> {
    let database = context.db_connection().await;
    let mut connection = database.acquire().await?;
    let mut achievements: Vec<Achievement> = Vec::new();

    let mode_res = sqlx::query("SELECT * FROM database_info WHERE key='achievements_mode'")
        .fetch_one(&mut *connection)
        .await?;

    let achievements_mode = mode_res.try_get("value")?;

    let db_achievements = sqlx::query(
        r#"SELECT id, key, name, description, visible_while_locked,
        unlock_time, image_url_locked, image_url_unlocked, rarity,
        rarity_level_description, rarity_level_slug
        FROM achievement WHERE ($1=0 OR changed=1)"#,
    )
    .bind(only_changed as u8)
    .fetch_all(&mut *connection)
    .await?;

    for row in db_achievements {
        let new_achievement = achievement_from_database_row(row);
        achievements.push(new_achievement);
    }

    Ok(DataSource::Local(AchievementData {
        achievements,
        mode: achievements_mode,
    }))
}

pub async fn set_achievements(
    database: SqlitePool,
    achievements: &Vec<Achievement>,
    mode: &str,
) -> Result<(), Error> {
    let mut connection = database.acquire().await?;
    let mut transaction = connection.begin().await?;

    for achievement in achievements {
        let achievement_id = achievement.achievement_id().parse::<i64>().unwrap();

        sqlx::query(
            "INSERT INTO achievement VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 0, $9, $10, $11)
            ON CONFLICT(id) DO UPDATE SET key=excluded.key,
            name=excluded.name, description=excluded.description,
            visible_while_locked=excluded.visible_while_locked,
            image_url_locked=excluded.image_url_locked,
            image_url_unlocked=excluded.image_url_unlocked,
            rarity=excluded.rarity, rarity_level_description=excluded.rarity_level_description,
            rarity_level_slug=excluded.rarity_level_slug
            ",
        )
        .bind(achievement_id)
        .bind(achievement.achievement_key())
        .bind(achievement.name())
        .bind(achievement.description())
        .bind(*achievement.visible() as u32)
        .bind(achievement.date_unlocked())
        .bind(achievement.image_url_locked())
        .bind(achievement.image_url_unlocked())
        .bind(achievement.rarity())
        .bind(achievement.rarity_level_description())
        .bind(achievement.rarity_level_slug())
        .execute(&mut *transaction)
        .await?;

        sqlx::query("UPDATE achievement SET unlock_time=$1 WHERE id=$2 AND changed=0")
            .bind(achievement.date_unlocked())
            .bind(achievement_id)
            .execute(&mut *transaction)
            .await?;
    }

    sqlx::query(
        r"INSERT INTO database_info VALUES 
          ('achievements_retrieved', '1'), ('achievements_mode', $1)
          ON CONFLICT(key) DO UPDATE SET value=excluded.value",
    )
    .bind(mode)
    .execute(&mut *transaction)
    .await?;

    transaction.commit().await?;
    Ok(())
}

pub async fn get_achievement(
    context: &HandlerContext,
    achievement_id: i64,
) -> Result<Achievement, Error> {
    let database = context.db_connection().await;
    let mut connection = database.acquire().await?;

    let result = sqlx::query(
        r#"SELECT id, key, name, description, visible_while_locked,
        unlock_time, image_url_locked, image_url_unlocked, rarity,
        rarity_level_description, rarity_level_slug
        FROM achievement WHERE id=$1"#,
    )
    .bind(achievement_id)
    .fetch_one(&mut *connection)
    .await?;

    Ok(achievement_from_database_row(result))
}

pub async fn get_achievement_by_key(
    context: &HandlerContext,
    achievement_key: String,
) -> Result<Achievement, Error> {
    let database = context.db_connection().await;
    let mut connection = database.acquire().await?;

    let result = sqlx::query(
        r#"SELECT id, key, name, description, visible_while_locked,
        unlock_time, image_url_locked, image_url_unlocked, rarity,
        rarity_level_description, rarity_level_slug
        FROM achievement WHERE key=$1"#,
    )
    .bind(achievement_key)
    .fetch_one(&mut *connection)
    .await?;

    Ok(achievement_from_database_row(result))
}

pub async fn set_achievement(
    context: &HandlerContext,
    achievement_id: i64,
    date_unlocked: Option<String>,
) -> Result<(), Error> {
    let database = context.db_connection().await;
    let mut connection = database.acquire().await?;

    sqlx::query("UPDATE achievement SET changed=1, unlock_time=? WHERE id=?")
        .bind(date_unlocked)
        .bind(achievement_id)
        .execute(&mut *connection)
        .await?;

    Ok(())
}

pub async fn reset_achievements(context: &HandlerContext) -> Result<(), Error> {
    let database = context.db_connection().await;
    let mut connection = database.acquire().await?;

    sqlx::query("UPDATE achievement SET changed=0, unlock_time=NULL")
        .execute(&mut *connection)
        .await?;
    Ok(())
}

pub async fn update_leaderboards(
    context: &HandlerContext,
    leaderboard_definitions: &Vec<LeaderboardDefinition>,
) -> Result<(), Error> {
    let mut connection = context.db_connection().await.acquire().await?;
    let mut transaction = connection.begin().await?;

    for def in leaderboard_definitions {
        let sort_method = match def.sort_method().as_str() {
            "desc" => "SORT_METHOD_DESCENDING",
            _ => "SORT_METHOD_ASCENDING",
        };
        let display_type = match def.display_type().as_str() {
            "seconds" => "DISPLAY_TYPE_TIME_SECONDS",
            "milliseconds" => "DISPLAY_TYPE_TIME_MILLISECONDS",
            _ => "DISPLAY_TYPE_NUMERIC",
        };
        log::trace!("Inserting new leaderboard entry {}", def.key());
        sqlx::query(
            r"INSERT INTO leaderboard (id, key, name, sort_method, display_type, changed)
                VALUES ($1, $2, $3, $4, $5, 0)
                ON CONFLICT(id) DO UPDATE
                SET key=excluded.key,name=excluded.name,
                sort_method=excluded.sort_method,display_type=excluded.display_type",
        )
        .bind(def.id())
        .bind(def.key())
        .bind(def.name())
        .bind(sort_method)
        .bind(display_type)
        .execute(&mut *transaction)
        .await?;
    }

    transaction.commit().await?;
    Ok(())
}

fn row_to_leaderboard_def(row: &SqliteRow) -> LeaderboardDefinition {
    let id: i64 = row.try_get("id").unwrap();
    let key: String = row.try_get("key").unwrap();
    let name: String = row.try_get("name").unwrap();
    let sort_method: String = row.try_get("sort_method").unwrap();
    let display_type: String = row.try_get("display_type").unwrap();

    let sort_method = match sort_method.as_str() {
        "SORT_METHOD_DESCENDING" => "desc",
        _ => "asc",
    }
    .to_string();
    let display_type = match display_type.as_str() {
        "DISPLAY_TYPE_TIME_SECONDS" => "seconds",
        "DISPLAY_TYPE_TIME_MILLISECONDS" => "milliseconds",
        _ => "numeric",
    }
    .to_string();
    LeaderboardDefinition::new(id.to_string(), key, name, sort_method, display_type)
}

pub async fn get_leaderboards_defs<I, K, V>(
    context: &HandlerContext,
    params: I,
) -> Result<Vec<LeaderboardDefinition>, Error>
where
    I: IntoIterator<Item = (K, V)>,
    K: AsRef<str>,
    V: AsRef<str> + std::fmt::Display,
{
    let mut connection = context.db_connection().await.acquire().await?;
    let data = sqlx::query("SELECT * FROM leaderboard")
        .fetch_all(&mut *connection)
        .await?;

    let leaderboards = data.iter().map(row_to_leaderboard_def);
    if let Some((_, value)) = params.into_iter().find(|(k, _v)| k.as_ref() == "keys") {
        let value = value.to_string();
        let ids: Vec<&str> = value.split(',').collect();
        return Ok(leaderboards
            .filter(|x| ids.contains(&x.id().as_str()))
            .collect());
    }
    Ok(leaderboards.collect())
}

pub async fn get_leaderboards_score_changed(
    context: &HandlerContext,
) -> Result<Vec<(i64, i32, u32, u32, bool, String)>, Error> {
    let mut connection = context.db_connection().await.acquire().await?;
    let mut leaderboards = Vec::new();
    let rows = sqlx::query("SELECT id, score, rank, force_update, details, entry_total_count FROM leaderboard WHERE changed=1")
                .fetch_all(&mut *connection)
                .await?;

    for row in rows {
        let id: i64 = row.try_get("id").unwrap();
        let score: i32 = row.try_get("score").unwrap();
        let rank: u32 = row.try_get("rank").unwrap();
        let entry_total_count: u32 = row.try_get("entry_total_count").unwrap();
        let force: bool = row.try_get("force_update").unwrap();
        let details: String = row.try_get("details").unwrap();
        leaderboards.push((id, score, rank, entry_total_count, force, details))
    }

    Ok(leaderboards)
}

pub async fn get_leaderboard_score(
    context: &HandlerContext,
    leaderboard_id: &str,
) -> Result<(i32, u32, u32, bool, String), Error> {
    let mut connection = context.db_connection().await.acquire().await?;
    let row =
        sqlx::query("SELECT score, rank, force_update, details, entry_total_count FROM leaderboard WHERE id = $1")
            .bind(leaderboard_id)
            .fetch_one(&mut *connection)
            .await?;
    let score: i32 = row.try_get("score").unwrap();
    let rank: u32 = row.try_get("rank").unwrap();
    let entry_total_count: u32 = row.try_get("entry_total_count").unwrap();
    let force: bool = row.try_get("force_update").unwrap();
    let details: String = row.try_get("details").unwrap();
    Ok((score, rank, entry_total_count, force, details))
}

pub async fn set_leaderboad_changed(
    context: &HandlerContext,
    leaderboard_id: &str,
    changed: bool,
) -> Result<(), Error> {
    let mut connection = context.db_connection().await.acquire().await?;
    sqlx::query("UPDATE leaderboard SET changed=$1 WHERE id = $2")
        .bind(changed)
        .bind(leaderboard_id)
        .execute(&mut *connection)
        .await?;

    Ok(())
}

pub async fn set_leaderboard_score(
    context: &HandlerContext,
    leaderboard_id: &str,
    score: i32,
    force: bool,
    details: &str,
) -> Result<(), Error> {
    let mut connection = context.db_connection().await.acquire().await?;
    sqlx::query("UPDATE leaderboard SET score=$1, force_update=$2, details=$3 WHERE id = $4")
        .bind(score)
        .bind(force as u8)
        .bind(details)
        .bind(leaderboard_id)
        .execute(&mut *connection)
        .await?;

    Ok(())
}

pub async fn set_leaderboard_rank(
    context: &HandlerContext,
    leaderboard_id: &str,
    rank: u32,
    total_entries: u32,
) -> Result<(), Error> {
    let mut connection = context.db_connection().await.acquire().await?;
    sqlx::query("UPDATE leaderboard SET score=$1, entry_total_count=$2 WHERE id = $3")
        .bind(rank)
        .bind(total_entries)
        .bind(leaderboard_id)
        .execute(&mut *connection)
        .await?;

    Ok(())
}

pub async fn get_session_time(context: &HandlerContext) -> Result<u32, Error> {
    let mut connection = context.db_connection().await.acquire().await?;

    let res = sqlx::query("SELECT time_played FROM game_info")
        .fetch_one(&mut *connection)
        .await?;

    let value: i64 = res.try_get(0)?;
    Ok(value as u32)
}

pub async fn set_session_time(context: &HandlerContext, time_sum: u32) -> Result<(), Error> {
    let mut connection = context.db_connection().await.acquire().await?;

    let res = sqlx::query("UPDATE game_info SET time_played=$1")
        .bind(time_sum)
        .execute(&mut *connection)
        .await?;

    if res.rows_affected() == 0 {
        sqlx::query("INSERT INTO game_info VALUES ($1)")
            .bind(time_sum)
            .execute(&mut *connection)
            .await?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::gog::stats::parse_stats_response_json;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn memory_db() -> SqlitePool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("in-memory sqlite");
        sqlx::query(SETUP_QUERY)
            .execute(&pool)
            .await
            .expect("schema setup");
        pool
    }

    fn overflowing_stats_payload() -> &'static str {
        r#"{
            "total_count": 1,
            "items": [{
                "stat_id": "42",
                "stat_key": "distance",
                "window": null,
                "increment_only": false,
                "type": "int",
                "value": 7,
                "min_value": 0,
                "max_value": 100000000000,
                "max_change": 100000000000,
                "default_value": 0
            }]
        }"#
    }

    #[tokio::test]
    async fn stores_and_loads_saturated_overflowing_int_stats() {
        let pool = memory_db().await;
        let stats = parse_stats_response_json(overflowing_stats_payload()).unwrap();
        set_statistics(pool.clone(), &stats).await.unwrap();

        let loaded = load_statistics(&pool, false).await.unwrap().into_inner();
        assert_eq!(loaded.len(), 1);
        match loaded[0].values() {
            FieldValue::Int {
                value,
                min_value,
                max_value,
                max_change,
                default_value,
            } => {
                assert_eq!(*value, 7);
                assert_eq!(*min_value, Some(0));
                assert_eq!(*max_value, Some(i32::MAX));
                assert_eq!(*max_change, Some(i32::MAX));
                assert_eq!(*default_value, Some(0));
            }
            other => panic!("expected int stat, got {other:?}"),
        }

        let stored_max: i64 = sqlx::query_scalar("SELECT max_value FROM int_statistic WHERE id=42")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(stored_max, i64::from(i32::MAX));
    }

    #[tokio::test]
    async fn saturates_oversized_integers_already_stored_in_sqlite() {
        let pool = memory_db().await;
        sqlx::query(
            "INSERT INTO statistic VALUES (42, 'distance', 'INT', 0, 0);
             INSERT INTO int_statistic VALUES (42, 100000000000, -100000000000, -100000000000, 100000000000, 4294967295);",
        )
        .execute(&pool)
        .await
        .unwrap();

        let loaded = load_statistics(&pool, false).await.unwrap().into_inner();
        match loaded[0].values() {
            FieldValue::Int {
                value,
                min_value,
                max_value,
                max_change,
                default_value,
            } => {
                assert_eq!(*value, i32::MAX);
                assert_eq!(*default_value, Some(i32::MIN));
                assert_eq!(*min_value, Some(i32::MIN));
                assert_eq!(*max_value, Some(i32::MAX));
                assert_eq!(*max_change, Some(i32::MAX));
            }
            other => panic!("expected int stat, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn sqlite_integer_columns_can_store_values_beyond_i32() {
        let pool = memory_db().await;
        sqlx::query(
            "INSERT INTO statistic VALUES (1, 'distance', 'INT', 0, 0);
             INSERT INTO int_statistic VALUES (1, 0, 0, 0, 100000000000, NULL);",
        )
        .execute(&pool)
        .await
        .unwrap();

        let stored: i64 = sqlx::query_scalar("SELECT max_value FROM int_statistic WHERE id=1")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(stored, 100000000000);

        let decoded_as_i32 =
            sqlx::query_scalar::<_, i32>("SELECT max_value FROM int_statistic WHERE id=1")
                .fetch_one(&pool)
                .await;
        assert!(
            decoded_as_i32.is_err(),
            "sqlx should reject decoding 100000000000 as i32"
        );
    }
}
