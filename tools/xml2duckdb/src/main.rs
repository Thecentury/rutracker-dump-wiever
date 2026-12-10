use duckdb::{params, Connection};
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use quick_xml::events::{BytesStart, Event};
use quick_xml::reader::Reader;
use std::collections::{HashMap, HashSet};
use std::env;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Instant;

struct Config {
    input: String,
    output: PathBuf,
    include_deleted: bool,
    skip_descriptions: bool,
    overwrite: bool,
    limit: Option<u64>,
}

#[derive(PartialEq, Eq)]
enum ActiveField {
    None,
    Title,
    Forum,
    Content,
}

#[derive(Default)]
struct TorrentRecord {
    id: Option<i64>,
    date_reg: String,
    size_b: i64,
    hash_info: String,
    title: String,
    forum_id: i32,
    forum_raw: String,
    content: String,
    is_deleted: bool,
}

impl TorrentRecord {
    fn reset(&mut self) {
        self.id = None;
        self.date_reg.clear();
        self.size_b = 0;
        self.hash_info.clear();
        self.title.clear();
        self.forum_id = 0;
        self.forum_raw.clear();
        self.content.clear();
        self.is_deleted = false;
    }
}

struct ForumInfo {
    name: String,
    category_id: i32,
    subcategory: String,
}

fn print_usage() {
    eprintln!(
        "Usage:\n\
           xml2duckdb <input.xml.xz | input.xml | -> <output.duckdb> [OPTIONS]\n\
           xml2duckdb --verify <output.duckdb>\n\
         \n\
         Options:\n\
           --include-deleted     Include torrents marked with <del/> (skipped by default)\n\
           --skip-descriptions   Do not store compressed <content> descriptions\n\
           --overwrite           Overwrite output DuckDB file if it already exists\n\
           --limit <N>           Stop after inserting N torrents (useful for testing)\n\
           --verify <DB>         Verify an existing DuckDB file against infotor-tau queries\n\
           -h, --help            Show this help message"
    );
}

fn parse_args() -> Result<Config, String> {
    let mut args = env::args().skip(1);
    let mut positional = Vec::new();
    let mut include_deleted = false;
    let mut skip_descriptions = false;
    let mut overwrite = false;
    let mut limit = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print_usage();
                std::process::exit(0);
            }
            "--include-deleted" => include_deleted = true,
            "--skip-descriptions" => skip_descriptions = true,
            "--overwrite" => overwrite = true,
            "--limit" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--limit requires a numeric value".to_string())?;
                let n: u64 = val
                    .parse()
                    .map_err(|_| format!("Invalid --limit value: {}", val))?;
                limit = Some(n);
            }
            s if s.starts_with("--") => {
                return Err(format!("Unknown option: {}", s));
            }
            _ => positional.push(arg),
        }
    }

    if positional.len() != 2 {
        return Err("Expected <input> and <output.duckdb> arguments".to_string());
    }

    Ok(Config {
        input: positional[0].clone(),
        output: PathBuf::from(&positional[1]),
        include_deleted,
        skip_descriptions,
        overwrite,
        limit,
    })
}

/// Normalize "YYYY.MM.DD HH:MM:SS" -> "YYYY-MM-DD HH:MM:SS" so DuckDB CAST(... AS TIMESTAMP) works.
fn normalize_date(raw: &str) -> String {
    let bytes = raw.as_bytes();
    if bytes.len() >= 10 && bytes[4] == b'.' && bytes[7] == b'.' {
        let mut out = raw.to_string();
        // Safe because ASCII '.' and '-' are single-byte UTF-8.
        unsafe {
            let b = out.as_bytes_mut();
            b[4] = b'-';
            b[7] = b'-';
        }
        out
    } else {
        raw.to_string()
    }
}

/// Split "<Category> - <Subcategory> - <Forum>" into (category, subcategory, forum).
/// Uses splitn(3, " - ") so forum names containing " - " (e.g. "СССР - Канада") stay intact.
fn split_hierarchy(raw: &str) -> (&str, &str, &str) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return ("Без категории", "", "Без форума");
    }
    let mut parts = trimmed.splitn(3, " - ");
    let first = parts.next().unwrap_or("").trim();
    match (parts.next(), parts.next()) {
        (Some(second), Some(third)) => (first, second.trim(), third.trim()),
        (Some(second), None) => (first, "", second.trim()),
        (None, _) => ("Без категории", "", first),
    }
}

fn resolve_entity(entity: &str) -> Option<String> {
    match entity {
        "amp" => Some("&".to_string()),
        "lt" => Some("<".to_string()),
        "gt" => Some(">".to_string()),
        "quot" => Some("\"".to_string()),
        "apos" => Some("'".to_string()),
        _ if entity.starts_with("#x") || entity.starts_with("#X") => {
            u32::from_str_radix(&entity[2..], 16)
                .ok()
                .and_then(char::from_u32)
                .map(|c| c.to_string())
        }
        _ if entity.starts_with('#') => entity[1..]
            .parse::<u32>()
            .ok()
            .and_then(char::from_u32)
            .map(|c| c.to_string()),
        _ => None,
    }
}

fn compress_zlib(text: &str, scratch: &mut Vec<u8>) -> Result<(), String> {
    scratch.clear();
    let mut encoder = ZlibEncoder::new(scratch, Compression::default());
    encoder
        .write_all(text.as_bytes())
        .map_err(|e| format!("zlib write error: {}", e))?;
    encoder
        .finish()
        .map_err(|e| format!("zlib finish error: {}", e))?;
    Ok(())
}

fn parse_outer_torrent_attrs(e: &BytesStart<'_>, rec: &mut TorrentRecord) {
    for attr in e.attributes().flatten() {
        let val = String::from_utf8_lossy(attr.value.as_ref());
        match attr.key.as_ref() {
            b"id" => rec.id = val.parse::<i64>().ok(),
            b"registred_at" | b"registered_at" => rec.date_reg = normalize_date(&val),
            b"size" => rec.size_b = val.parse::<i64>().unwrap_or(0),
            _ => {}
        }
    }
}

fn parse_inner_torrent_attrs(e: &BytesStart<'_>, rec: &mut TorrentRecord) {
    for attr in e.attributes().flatten() {
        if attr.key.as_ref() == b"hash" {
            rec.hash_info = String::from_utf8_lossy(attr.value.as_ref()).into_owned();
        }
    }
}

fn parse_forum_attrs(e: &BytesStart<'_>, rec: &mut TorrentRecord) {
    for attr in e.attributes().flatten() {
        if attr.key.as_ref() == b"id" {
            let val = String::from_utf8_lossy(attr.value.as_ref());
            rec.forum_id = val.parse::<i32>().unwrap_or(0);
        }
    }
}

fn open_input(input: &str) -> Result<(Box<dyn BufRead>, Option<Child>), String> {
    const BUF_CAP: usize = 4 * 1024 * 1024;
    if input == "-" {
        let reader = BufReader::with_capacity(BUF_CAP, io::stdin());
        Ok((Box::new(reader), None))
    } else if input.ends_with(".xz") {
        let mut child = Command::new("xz")
            .args(["-dc", "-T0", input])
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("Failed to spawn `xz -dc -T0`: {}", e))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Failed to capture stdout from `xz`".to_string())?;
        let reader = BufReader::with_capacity(BUF_CAP, stdout);
        Ok((Box::new(reader), Some(child)))
    } else {
        let file = File::open(input)
            .map_err(|e| format!("Failed to open input file {}: {}", input, e))?;
        let reader = BufReader::with_capacity(BUF_CAP, file);
        Ok((Box::new(reader), None))
    }
}

fn prepare_output_path(path: &Path, overwrite: bool) -> Result<(), String> {
    if path.exists() {
        if !overwrite {
            return Err(format!(
                "Output file {} already exists. Pass --overwrite to replace it.",
                path.display()
            ));
        }
        fs::remove_file(path)
            .map_err(|e| format!("Failed to remove existing {}: {}", path.display(), e))?;
    }
    let wal_path = PathBuf::from(format!("{}.wal", path.display()));
    if wal_path.exists() {
        let _ = fs::remove_file(&wal_path);
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create directory {}: {}", parent.display(), e))?;
        }
    }
    Ok(())
}

fn run(cfg: Config) -> Result<(), String> {
    prepare_output_path(&cfg.output, cfg.overwrite)?;

    let conn = Connection::open(&cfg.output)
        .map_err(|e| format!("Failed to open DuckDB {}: {}", cfg.output.display(), e))?;

    // Exact schema expected by infotor-tau (src-tauri/src/lib.rs)
    conn.execute_batch(
        "CREATE TABLE category (code_category INTEGER PRIMARY KEY, name_category TEXT, load_category BOOLEAN);
         CREATE TABLE forum (code_forum INTEGER PRIMARY KEY, name_forum TEXT, category_id INTEGER, subcategory TEXT);
         CREATE TABLE torrent (file_id BIGINT PRIMARY KEY, hash_info TEXT, title TEXT, size_b BIGINT, date_reg TEXT, forum_id INTEGER);
         CREATE TABLE torrent_description (file_id BIGINT PRIMARY KEY, content_gz BLOB);",
    )
    .map_err(|e| format!("Failed to create schema: {}", e))?;

    let (input_reader, mut xz_child) = open_input(&cfg.input)?;
    let mut xml = Reader::from_reader(input_reader);
    xml.config_mut().trim_text(false);
    xml.config_mut().check_end_names = false;

    let mut categories: HashMap<String, i32> = HashMap::new();
    let mut forums: HashMap<i32, ForumInfo> = HashMap::new();
    let mut seen_ids: HashSet<i64> = HashSet::with_capacity(2_000_000);

    let mut inserted: u64 = 0;
    let mut descriptions_stored: u64 = 0;
    let mut raw_desc_bytes: u64 = 0;
    let mut compressed_desc_bytes: u64 = 0;
    let mut skipped_deleted: u64 = 0;
    let mut skipped_duplicates: u64 = 0;
    let mut skipped_invalid: u64 = 0;

    let mut torrent_depth: u32 = 0;
    let mut active_field = ActiveField::None;
    let mut rec = TorrentRecord::default();
    let mut buf = Vec::with_capacity(64 * 1024);
    let mut gz_buf = Vec::with_capacity(16 * 1024);

    let start_time = Instant::now();
    eprintln!(
        "Converting {} -> {} (include_deleted={}, descriptions={}, limit={:?})",
        cfg.input,
        cfg.output.display(),
        cfg.include_deleted,
        !cfg.skip_descriptions,
        cfg.limit
    );

    {
        let mut torrent_app = conn
            .appender("torrent")
            .map_err(|e| format!("Failed to create torrent appender: {}", e))?;
        let mut desc_app = conn
            .appender("torrent_description")
            .map_err(|e| format!("Failed to create description appender: {}", e))?;

        loop {
            buf.clear();
            match xml.read_event_into(&mut buf) {
                Ok(Event::Start(e)) => match e.name().as_ref() {
                    b"torrent" => {
                        if torrent_depth == 0 {
                            rec.reset();
                            parse_outer_torrent_attrs(&e, &mut rec);
                        } else {
                            parse_inner_torrent_attrs(&e, &mut rec);
                        }
                        torrent_depth += 1;
                    }
                    b"title" if torrent_depth == 1 => {
                        rec.title.clear();
                        active_field = ActiveField::Title;
                    }
                    b"forum" if torrent_depth == 1 => {
                        rec.forum_raw.clear();
                        parse_forum_attrs(&e, &mut rec);
                        active_field = ActiveField::Forum;
                    }
                    b"content" if torrent_depth == 1 && !cfg.skip_descriptions => {
                        rec.content.clear();
                        active_field = ActiveField::Content;
                    }
                    b"del" if torrent_depth == 1 => {
                        rec.is_deleted = true;
                    }
                    _ => {}
                },
                Ok(Event::Empty(e)) => match e.name().as_ref() {
                    b"torrent" if torrent_depth == 1 => {
                        parse_inner_torrent_attrs(&e, &mut rec);
                    }
                    b"del" if torrent_depth == 1 => {
                        rec.is_deleted = true;
                    }
                    b"forum" if torrent_depth == 1 => {
                        parse_forum_attrs(&e, &mut rec);
                    }
                    _ => {}
                },
                Ok(Event::Text(e)) => match active_field {
                    ActiveField::Title => {
                        if let Ok(s) = e.decode() {
                            rec.title.push_str(&s);
                        }
                    }
                    ActiveField::Forum => {
                        if let Ok(s) = e.decode() {
                            rec.forum_raw.push_str(&s);
                        }
                    }
                    ActiveField::Content => {
                        if let Ok(s) = e.decode() {
                            rec.content.push_str(&s);
                        }
                    }
                    ActiveField::None => {}
                },
                Ok(Event::CData(e)) => match active_field {
                    ActiveField::Title => {
                        rec.title.push_str(&String::from_utf8_lossy(e.as_ref()));
                    }
                    ActiveField::Forum => {
                        rec.forum_raw.push_str(&String::from_utf8_lossy(e.as_ref()));
                    }
                    ActiveField::Content => {
                        rec.content.push_str(&String::from_utf8_lossy(e.as_ref()));
                    }
                    ActiveField::None => {}
                },
                Ok(Event::GeneralRef(e)) => match active_field {
                    ActiveField::Title | ActiveField::Forum | ActiveField::Content => {
                        let entity = String::from_utf8_lossy(e.as_ref());
                        let resolved = resolve_entity(&entity)
                            .unwrap_or_else(|| format!("&{};", entity));
                        match active_field {
                            ActiveField::Title => rec.title.push_str(&resolved),
                            ActiveField::Forum => rec.forum_raw.push_str(&resolved),
                            ActiveField::Content => rec.content.push_str(&resolved),
                            ActiveField::None => {}
                        }
                    }
                    ActiveField::None => {}
                },
                Ok(Event::End(e)) => match e.name().as_ref() {
                    b"title" if active_field == ActiveField::Title => {
                        active_field = ActiveField::None;
                    }
                    b"forum" if active_field == ActiveField::Forum => {
                        active_field = ActiveField::None;
                    }
                    b"content" if active_field == ActiveField::Content => {
                        active_field = ActiveField::None;
                    }
                    b"torrent" if torrent_depth > 0 => {
                        torrent_depth -= 1;
                        if torrent_depth == 0 {
                            active_field = ActiveField::None;

                            if rec.is_deleted && !cfg.include_deleted {
                                skipped_deleted += 1;
                            } else if let Some(file_id) = rec.id {
                                if !seen_ids.insert(file_id) {
                                    skipped_duplicates += 1;
                                } else {
                                    let (cat_name, subcat_name, forum_name) =
                                        split_hierarchy(&rec.forum_raw);
                                    let next_cat_id = (categories.len() as i32) + 1;
                                    let cat_id = *categories
                                        .entry(cat_name.to_string())
                                        .or_insert(next_cat_id);
                                    forums.entry(rec.forum_id).or_insert_with(|| ForumInfo {
                                        name: forum_name.to_string(),
                                        category_id: cat_id,
                                        subcategory: subcat_name.to_string(),
                                    });

                                    torrent_app
                                        .append_row(params![
                                            file_id,
                                            rec.hash_info.as_str(),
                                            rec.title.as_str(),
                                            rec.size_b,
                                            rec.date_reg.as_str(),
                                            rec.forum_id
                                        ])
                                        .map_err(|err| {
                                            format!(
                                                "Failed to append torrent {}: {}",
                                                file_id, err
                                            )
                                        })?;

                                    if !cfg.skip_descriptions && !rec.content.is_empty() {
                                        compress_zlib(&rec.content, &mut gz_buf)?;
                                        raw_desc_bytes += rec.content.len() as u64;
                                        compressed_desc_bytes += gz_buf.len() as u64;
                                        desc_app
                                            .append_row(params![file_id, gz_buf.as_slice()])
                                            .map_err(|err| {
                                                format!(
                                                    "Failed to append description {}: {}",
                                                    file_id, err
                                                )
                                            })?;
                                        descriptions_stored += 1;
                                    }

                                    inserted += 1;
                                    if inserted % 100_000 == 0 {
                                        let secs = start_time.elapsed().as_secs_f64().max(0.001);
                                        eprintln!(
                                            "  {} torrents inserted ({} deleted skipped) in {:.1}s ({:.0} rows/s)",
                                            inserted,
                                            skipped_deleted,
                                            secs,
                                            inserted as f64 / secs
                                        );
                                    }
                                    if let Some(lim) = cfg.limit {
                                        if inserted >= lim {
                                            break;
                                        }
                                    }
                                }
                            } else {
                                skipped_invalid += 1;
                            }
                        }
                    }
                    _ => {}
                },
                Ok(Event::Eof) => break,
                Err(err) => {
                    return Err(format!(
                        "XML parse error at byte {}: {}",
                        xml.error_position(),
                        err
                    ));
                }
                _ => {}
            }
        }

        torrent_app
            .flush()
            .map_err(|e| format!("Failed to flush torrent appender: {}", e))?;
        desc_app
            .flush()
            .map_err(|e| format!("Failed to flush description appender: {}", e))?;
    }

    if let Some(mut child) = xz_child.take() {
        if cfg.limit.is_some() {
            let _ = child.kill();
            let _ = child.wait();
        } else {
            let status = child
                .wait()
                .map_err(|e| format!("Failed to wait for xz: {}", e))?;
            if !status.success() {
                return Err(format!("xz exited with non-zero status: {}", status));
            }
        }
    }

    {
        let mut cat_app = conn
            .appender("category")
            .map_err(|e| format!("Failed to create category appender: {}", e))?;
        let mut sorted_cats: Vec<(i32, &String)> =
            categories.iter().map(|(name, &id)| (id, name)).collect();
        sorted_cats.sort_by_key(|(id, _)| *id);
        for (id, name) in sorted_cats {
            cat_app
                .append_row(params![id, name.as_str(), true])
                .map_err(|e| format!("Failed to append category {}: {}", id, e))?;
        }
        cat_app
            .flush()
            .map_err(|e| format!("Failed to flush category appender: {}", e))?;
    }

    {
        let mut forum_app = conn
            .appender("forum")
            .map_err(|e| format!("Failed to create forum appender: {}", e))?;
        let mut sorted_forums: Vec<(i32, &ForumInfo)> =
            forums.iter().map(|(&id, v)| (id, v)).collect();
        sorted_forums.sort_by_key(|(id, _)| *id);
        for (id, info) in sorted_forums {
            forum_app
                .append_row(params![
                    id,
                    info.name.as_str(),
                    info.category_id,
                    info.subcategory.as_str()
                ])
                .map_err(|e| format!("Failed to append forum {}: {}", id, e))?;
        }
        forum_app
            .flush()
            .map_err(|e| format!("Failed to flush forum appender: {}", e))?;
    }

    conn.execute_batch("CHECKPOINT;")
        .map_err(|e| format!("Failed to checkpoint DuckDB: {}", e))?;

    let elapsed = start_time.elapsed().as_secs_f64();
    let ratio = if raw_desc_bytes > 0 {
        (compressed_desc_bytes as f64 / raw_desc_bytes as f64) * 100.0
    } else {
        0.0
    };
    eprintln!(
        "Done in {:.2}s!\n  Torrents inserted:  {}\n  Descriptions:       {} ({:.1} MiB raw -> {:.1} MiB zlib, {:.1}%)\n  Deleted skipped:    {}\n  Duplicates skipped: {}\n  Invalid skipped:    {}\n  Categories:         {}\n  Forums:             {}\n  Output:             {}",
        elapsed,
        inserted,
        descriptions_stored,
        raw_desc_bytes as f64 / (1024.0 * 1024.0),
        compressed_desc_bytes as f64 / (1024.0 * 1024.0),
        ratio,
        skipped_deleted,
        skipped_duplicates,
        skipped_invalid,
        categories.len(),
        forums.len(),
        cfg.output.display()
    );

    Ok(())
}

fn verify_db(path: &Path) -> Result<(), String> {
    let conn = Connection::open(path)
        .map_err(|e| format!("Failed to open DuckDB {}: {}", path.display(), e))?;

    let cats: i64 = conn
        .query_row("SELECT COUNT(*) FROM category", [], |r| r.get(0))
        .map_err(|e| format!("category count failed: {}", e))?;
    let forums: i64 = conn
        .query_row("SELECT COUNT(*) FROM forum", [], |r| r.get(0))
        .map_err(|e| format!("forum count failed: {}", e))?;
    let torrents: i64 = conn
        .query_row("SELECT COUNT(*) FROM torrent", [], |r| r.get(0))
        .map_err(|e| format!("torrent count failed: {}", e))?;
    let descs: i64 = conn
        .query_row("SELECT COUNT(*) FROM torrent_description", [], |r| r.get(0))
        .unwrap_or(0);

    let valid_dates: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM torrent t \
             LEFT JOIN forum f ON t.forum_id = f.code_forum \
             LEFT JOIN category c ON f.category_id = c.code_category \
             WHERE CAST(t.date_reg AS TIMESTAMP) IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .map_err(|e| format!("timestamp cast query failed: {}", e))?;

    println!(
        "Verified {}: categories={}, forums={}, torrents={}, descriptions={}, valid_timestamps={}",
        path.display(),
        cats,
        forums,
        torrents,
        descs,
        valid_dates
    );

    let mut stmt = conn
        .prepare(
            "SELECT t.file_id, t.hash_info, t.title, t.size_b, t.date_reg, COALESCE(f.subcategory, ''), f.name_forum, c.name_category, d.content_gz \
             FROM torrent t \
             LEFT JOIN forum f ON t.forum_id = f.code_forum \
             LEFT JOIN category c ON f.category_id = c.code_category \
             LEFT JOIN torrent_description d ON t.file_id = d.file_id \
             LIMIT 3",
        )
        .map_err(|e| format!("sample query failed: {}", e))?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, Option<Vec<u8>>>(8)?,
            ))
        })
        .map_err(|e| format!("sample query_map failed: {}", e))?;

    for row in rows.flatten() {
        let desc_info = match row.8 {
            Some(bytes) => {
                let mut dec = ZlibDecoder::new(bytes.as_slice());
                let mut text = String::new();
                match dec.read_to_string(&mut text) {
                    Ok(_) => format!("desc={}B->{}B", bytes.len(), text.len()),
                    Err(e) => format!("desc_err={}", e),
                }
            }
            None => "no_desc".to_string(),
        };
        println!(
            "  [{}] {} | {} | {} / {} / {} | {} | {}",
            row.0,
            row.4,
            &row.1[..row.1.len().min(8)],
            row.7,
            row.5,
            row.6,
            desc_info,
            row.2
        );
    }

    Ok(())
}

fn main() {
    let raw_args: Vec<String> = env::args().skip(1).collect();
    if raw_args.len() == 2 && raw_args[0] == "--verify" {
        if let Err(e) = verify_db(Path::new(&raw_args[1])) {
            eprintln!("Error: {}", e);
            std::process::exit(1);
        }
        return;
    }

    match parse_args().and_then(run) {
        Ok(()) => {}
        Err(e) => {
            eprintln!("Error: {}", e);
            std::process::exit(1);
        }
    }
}
