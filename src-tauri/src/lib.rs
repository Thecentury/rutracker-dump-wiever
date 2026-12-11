use duckdb::Connection;
use flate2::read::ZlibDecoder;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tauri::{AppHandle, Manager};

const MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024; // 10 MB
const MAX_IMAGE_CACHE_ENTRIES: usize = 128;

fn http_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::limited(10))
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(10))
            .user_agent("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
            .build()
            .expect("failed to build reqwest client")
    })
}

fn image_cache() -> &'static Mutex<HashMap<String, String>> {
    static CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn detect_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 8 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.len() >= 3 && bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.len() >= 6 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.len() >= 2 && &bytes[0..2] == b"BM" {
        Some("image/bmp")
    } else if bytes.len() >= 12
        && &bytes[4..8] == b"ftyp"
        && (&bytes[8..12] == b"avif" || &bytes[8..12] == b"avis")
    {
        Some("image/avif")
    } else {
        None
    }
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(((input.len() + 2) / 3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn extract_origin(url: &str) -> Option<String> {
    let scheme_end = url.find("://")?;
    let rest = &url[scheme_end + 3..];
    let host_end = rest.find('/').unwrap_or(rest.len());
    Some(format!("{}/", &url[..scheme_end + 3 + host_end]))
}

async fn try_fetch_image_bytes(
    client: &reqwest::Client,
    url: &str,
    referer: Option<&str>,
) -> Result<(Vec<u8>, &'static str), String> {
    let mut req = client
        .get(url)
        .header(
            reqwest::header::ACCEPT,
            "image/avif,image/webp,image/apng,image/*,*/*;q=0.8",
        );
    if let Some(r) = referer {
        req = req.header(reqwest::header::REFERER, r);
    }

    let resp = req.send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status().as_u16()));
    }
    if let Some(len) = resp.content_length() {
        if len as usize > MAX_IMAGE_BYTES {
            return Err("Image too large".to_string());
        }
    }

    let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err("Image too large".to_string());
    }

    let mime = detect_image_mime(&bytes)
        .ok_or_else(|| "Response is not a valid image (likely HTML redirect)".to_string())?;
    Ok((bytes.to_vec(), mime))
}

#[tauri::command]
async fn fetch_image(url: String) -> Result<String, String> {
    let trimmed = url.trim();
    if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
        return Err("Unsupported URL scheme".to_string());
    }

    if let Ok(cache) = image_cache().lock() {
        if let Some(data_uri) = cache.get(trimmed) {
            return Ok(data_uri.clone());
        }
    }

    let client = http_client();

    // 1. Try direct fetch (follows up to 10 redirects automatically)
    let mut result = try_fetch_image_bytes(client, trimmed, None).await;

    // 2. If blocked (e.g. anti-hotlink) or non-image, retry with own origin as Referer
    if result.is_err() {
        if let Some(origin) = extract_origin(trimmed) {
            result = try_fetch_image_bytes(client, trimmed, Some(&origin)).await;
        }
    }

    // 3. If original URL was plain http://, try upgrading to https://
    if result.is_err() && trimmed.starts_with("http://") {
        let https_url = format!("https://{}", &trimmed[7..]);
        result = try_fetch_image_bytes(client, &https_url, None).await;
    }

    let (bytes, mime) = result?;
    let data_uri = format!("data:{};base64,{}", mime, encode_base64(&bytes));

    if let Ok(mut cache) = image_cache().lock() {
        if cache.len() >= MAX_IMAGE_CACHE_ENTRIES {
            cache.clear();
        }
        cache.insert(trimmed.to_string(), data_uri.clone());
    }

    Ok(data_uri)
}

#[derive(Serialize, Deserialize, Clone)]
pub struct TorrentRow {
    id: i64,
    hash: String,
    title: String,
    size: String,
    date: String,
    forum: String,
    subcategory: String,
    category: String,
}

// Получение пути к локальной базе данных DuckDB в папке приложения
fn get_db_path(app: &AppHandle) -> PathBuf {
    let mut path = app.path().app_data_dir().unwrap_or_default();
    let _ = fs::create_dir_all(&path);
    path.push("tau_infotor.duckdb");
    path
}

fn get_ui_state_path(app: &AppHandle) -> PathBuf {
    let mut path = app.path().app_data_dir().unwrap_or_default();
    let _ = fs::create_dir_all(&path);
    path.push("ui_state.json");
    path
}

#[derive(Serialize, Deserialize, Default)]
struct UiState {
    selected_categories: Vec<String>,
}

#[tauri::command]
async fn load_selected_categories(app: AppHandle) -> Result<Vec<String>, String> {
    let path = get_ui_state_path(&app);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let state: UiState = serde_json::from_str(&text).unwrap_or_default();
    Ok(state.selected_categories)
}

#[tauri::command]
async fn save_selected_categories(app: AppHandle, categories: Vec<String>) -> Result<(), String> {
    let path = get_ui_state_path(&app);
    let state = UiState {
        selected_categories: categories,
    };
    let text = serde_json::to_string_pretty(&state).map_err(|e| e.to_string())?;
    fs::write(&path, text).map_err(|e| e.to_string())
}

// Инициализация структуры таблиц базы данных
fn init_duckdb_schema(conn: &Connection) -> Result<(), duckdb::Error> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS category (code_category INTEGER PRIMARY KEY, name_category TEXT, load_category BOOLEAN);
         CREATE TABLE IF NOT EXISTS forum (code_forum INTEGER PRIMARY KEY, name_forum TEXT, category_id INTEGER, subcategory TEXT);
         ALTER TABLE forum ADD COLUMN IF NOT EXISTS subcategory TEXT;
         CREATE TABLE IF NOT EXISTS torrent (file_id BIGINT PRIMARY KEY, hash_info TEXT, title TEXT, size_b BIGINT, date_reg TEXT, forum_id INTEGER);
         CREATE TABLE IF NOT EXISTS torrent_description (file_id BIGINT PRIMARY KEY, content_gz BLOB);",
    )
}

#[tauri::command]
async fn import_sqlite(app: AppHandle, sqlite_path: PathBuf) -> Result<String, String> {
    let db_path = get_db_path(&app);
    let conn = Connection::open(&db_path).map_err(|e| e.to_string())?;
    init_duckdb_schema(&conn).map_err(|e| e.to_string())?;

    // Безопасное экранирование одинарных кавычек в системном пути файла
    let safe_sqlite_path = sqlite_path.to_string_lossy().replace('\'', "''");

    // Пакетный перенос данных внутри единой быстрой транзакции
    let import_query = format!(
        "INSTALL sqlite; LOAD sqlite;
         ATTACH '{}' AS sqlite_db (TYPE SQLITE);
         BEGIN TRANSACTION;
         INSERT OR IGNORE INTO category SELECT * FROM sqlite_db.category;
         INSERT OR IGNORE INTO forum (code_forum, name_forum, category_id) SELECT code_forum, name_forum, category_id FROM sqlite_db.forum;
         INSERT OR IGNORE INTO torrent SELECT * FROM sqlite_db.torrent;
         COMMIT;
         DETACH sqlite_db;",
        safe_sqlite_path
    );

    conn.execute_batch(&import_query)
        .map_err(|e| format!("Ошибка выполнения SQL-импорта: {}", e))?;

    Ok("Импорт успешно завершен!".to_string())
}

#[tauri::command]
async fn get_subcategories_by_category(
    app: AppHandle,
    categories: Option<Vec<String>>,
) -> Result<serde_json::Value, String> {
    let db_path = get_db_path(&app);
    let conn = Connection::open(&db_path).map_err(|e| e.to_string())?;
    init_duckdb_schema(&conn).map_err(|e| e.to_string())?;

    let mut query =
        "SELECT DISTINCT subcategory FROM forum WHERE subcategory IS NOT NULL AND subcategory != ''"
            .to_string();
    let mut params: Vec<String> = Vec::new();

    if let Some(cats) = categories {
        let non_empty: Vec<String> = cats.into_iter().filter(|c| !c.is_empty()).collect();
        if !non_empty.is_empty() {
            let placeholders = vec!["?"; non_empty.len()].join(", ");
            query.push_str(&format!(" AND category_id IN ({})", placeholders));
            params.extend(non_empty);
        }
    }
    query.push_str(" ORDER BY subcategory ASC");

    let mut stmt = conn.prepare(&query).map_err(|e| e.to_string())?;
    let param_slices: Vec<&str> = params.iter().map(|s| s.as_str()).collect();

    let rows = stmt
        .query_map(duckdb::params_from_iter(param_slices.iter()), |row| {
            row.get::<_, String>(0)
        })
        .map_err(|e| e.to_string())?;

    let subcategories: Vec<String> = rows.filter_map(|r| r.ok()).collect();
    Ok(serde_json::json!(subcategories))
}

#[tauri::command]
async fn get_forums_by_category(
    app: AppHandle,
    categories: Option<Vec<String>>,
    subcategory: Option<String>,
) -> Result<serde_json::Value, String> {
    let db_path = get_db_path(&app);
    let conn = Connection::open(&db_path).map_err(|e| e.to_string())?;
    init_duckdb_schema(&conn).map_err(|e| e.to_string())?;

    let mut query =
        "SELECT DISTINCT name_forum FROM forum WHERE name_forum IS NOT NULL".to_string();
    let mut params: Vec<String> = Vec::new();

    if let Some(cats) = categories {
        let non_empty: Vec<String> = cats.into_iter().filter(|c| !c.is_empty()).collect();
        if !non_empty.is_empty() {
            let placeholders = vec!["?"; non_empty.len()].join(", ");
            query.push_str(&format!(" AND category_id IN ({})", placeholders));
            params.extend(non_empty);
        }
    }
    if let Some(subcat) = subcategory {
        if !subcat.is_empty() {
            query.push_str(" AND subcategory = ?");
            params.push(subcat);
        }
    }
    query.push_str(" ORDER BY name_forum ASC");

    let mut stmt = conn.prepare(&query).map_err(|e| e.to_string())?;
    let param_slices: Vec<&str> = params.iter().map(|s| s.as_str()).collect();

    let rows = stmt
        .query_map(duckdb::params_from_iter(param_slices.iter()), |row| {
            row.get::<_, String>(0)
        })
        .map_err(|e| e.to_string())?;

    let forums: Vec<String> = rows.filter_map(|r| r.ok()).collect();
    Ok(serde_json::json!(forums))
}

#[tauri::command]
async fn get_torrent_description(app: AppHandle, file_id: i64) -> Result<Option<String>, String> {
    let db_path = get_db_path(&app);
    let conn = Connection::open(&db_path).map_err(|e| e.to_string())?;
    init_duckdb_schema(&conn).map_err(|e| e.to_string())?;

    let mut stmt = conn
        .prepare("SELECT content_gz FROM torrent_description WHERE file_id = ?")
        .map_err(|e| e.to_string())?;

    let blob_opt: Option<Vec<u8>> = match stmt.query_row([file_id], |row| row.get(0)) {
        Ok(bytes) => Some(bytes),
        Err(duckdb::Error::QueryReturnedNoRows) => None,
        Err(e) => return Err(e.to_string()),
    };

    match blob_opt {
        Some(bytes) if !bytes.is_empty() => {
            let mut decoder = ZlibDecoder::new(bytes.as_slice());
            let mut text = String::new();
            decoder
                .read_to_string(&mut text)
                .map_err(|e| format!("Ошибка распаковки описания: {}", e))?;
            Ok(Some(text))
        }
        _ => Ok(None),
    }
}

#[tauri::command]
async fn get_data(
    app: AppHandle,
    search: String,
    categories: Option<Vec<String>>,
    category_name: Option<String>,
    subcategory: Option<String>,
    forum: String,
    preset: String,
    limit: u32,
    offset: u32,
    sort_by: String,
    sort_order: String,
) -> Result<serde_json::Value, String> {
    let db_path = get_db_path(&app);
    let conn = Connection::open(&db_path).map_err(|e| e.to_string())?;
    init_duckdb_schema(&conn).map_err(|e| e.to_string())?;

    // Динамическая сборка фильтров и массива параметров для защиты от SQL-инъекций
    let mut filter_conditions = " WHERE 1=1 ".to_string();
    let mut query_params: Vec<String> = Vec::new();

    if !search.is_empty() {
        filter_conditions.push_str(" AND t.title ILIKE ? ");
        query_params.push(format!("%{}%", search));
    }
    if let Some(cat_name) = category_name {
        if !cat_name.is_empty() {
            filter_conditions.push_str(" AND c.name_category = ? ");
            query_params.push(cat_name);
        }
    } else if let Some(cats) = categories {
        let non_empty: Vec<String> = cats.into_iter().filter(|c| !c.is_empty()).collect();
        if !non_empty.is_empty() {
            let placeholders = vec!["?"; non_empty.len()].join(", ");
            filter_conditions.push_str(&format!(" AND c.code_category IN ({}) ", placeholders));
            query_params.extend(non_empty);
        }
    }
    if let Some(subcat) = subcategory {
        if !subcat.is_empty() {
            filter_conditions.push_str(" AND f.subcategory = ? ");
            query_params.push(subcat);
        }
    }
    if !forum.is_empty() {
        // Так как из JS передается текстовое название форума, фильтруем по name_forum
        filter_conditions.push_str(" AND f.name_forum = ? ");
        query_params.push(forum);
    }

    // Обработка встроенных пресетов приложения
    if preset == "recent" {
        filter_conditions
            .push_str(" AND CAST(t.date_reg AS TIMESTAMP) >= CURRENT_DATE - INTERVAL 30 DAY ");
    } else if preset == "large" {
        filter_conditions.push_str(" AND t.size_b > 10737418240 "); // Больше 10 ГБ
    } else if preset == "small" {
        filter_conditions.push_str(" AND t.size_b < 524288000 "); // Меньше 500 МБ
    }

    let from_clause = " FROM torrent t 
                        LEFT JOIN forum f ON t.forum_id = f.code_forum 
                        LEFT JOIN category c ON f.category_id = c.code_category ";

    // 1. Подсчет общего количества строк (для пагинации на фронтенде)
    let count_query = format!("SELECT COUNT(*){}{}", from_clause, filter_conditions);
    let mut count_stmt = conn.prepare(&count_query).map_err(|e| e.to_string())?;

    let param_slices: Vec<&str> = query_params.iter().map(|s| s.as_str()).collect();

    let total: i64 = count_stmt
        .query_row(duckdb::params_from_iter(param_slices.iter()), |row| {
            row.get(0)
        })
        .unwrap_or(0);

    // Валидация направления и поля сортировки
    let sql_order_field = match sort_by.as_str() {
        "Название торрента" => "t.title",
        "Размер" => "t.size_b",
        "Форум" => "f.name_forum",
        _ => "t.date_reg",
    };
    let order_direction = if sort_order.to_lowercase() == "asc" {
        "ASC"
    } else {
        "DESC"
    };

    // 2. Основной запрос получения пачки строк данных
    let data_query = format!(
        "SELECT t.file_id, t.hash_info, t.title, 
         CASE WHEN t.size_b >= 1073741824 THEN ROUND(t.size_b / 1073741824.0, 2) || ' ГБ' ELSE ROUND(t.size_b / 1048576.0, 2) || ' МБ' END,
         t.date_reg, COALESCE(f.name_forum, ''), COALESCE(f.subcategory, ''), COALESCE(c.name_category, '') 
         {} {} ORDER BY {} {} LIMIT {} OFFSET {}",
        from_clause, filter_conditions, sql_order_field, order_direction, limit, offset
    );

    let mut stmt = conn.prepare(&data_query).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(duckdb::params_from_iter(param_slices.iter()), |row| {
            Ok(TorrentRow {
                id: row.get(0)?,
                hash: row.get(1)?,
                title: row.get(2)?,
                size: row.get(3)?,
                date: row.get(4)?,
                forum: row.get(5)?,
                subcategory: row.get(6)?,
                category: row.get(7)?,
            })
        })
        .map_err(|e| e.to_string())?;

    let torrents: Vec<TorrentRow> = rows.filter_map(|r| r.ok()).collect();

    // 3. Выборка уникальных категорий для выпадающего списка
    let mut cat_stmt = conn
        .prepare("SELECT code_category, name_category FROM category WHERE name_category IS NOT NULL ORDER BY name_category ASC")
        .map_err(|e| e.to_string())?;

    let cat_rows = cat_stmt
        .query_map([], |row| {
            Ok(serde_json::json!({
                "code": row.get::<_, i64>(0)?.to_string(),
                "name": row.get::<_, String>(1)?
            }))
        })
        .map_err(|e| e.to_string())?;

    let categories: Vec<_> = cat_rows.filter_map(|r| r.ok()).collect();

    Ok(serde_json::json!({ "total": total, "torrents": torrents, "categories": categories }))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(target_os = "linux")]
    {
        std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
    }

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .setup(|app| {
            if let Some(window) = app.get_webview_window("main") {
                if let Some(icon) = app.default_window_icon() {
                    let _ = window.set_icon(icon.clone());
                }
                let _ = window.maximize();
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            import_sqlite,
            get_data,
            get_subcategories_by_category,
            get_forums_by_category,
            get_torrent_description,
            fetch_image,
            load_selected_categories,
            save_selected_categories
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
