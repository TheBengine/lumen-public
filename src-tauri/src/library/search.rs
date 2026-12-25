//! Library search over the files Lumen knows (rated, rejected, tagged or edited files).

use super::key;
use crate::db::Db;
use crate::error::MediaError;
use rusqlite::functions::FunctionFlags;
use rusqlite::types::Value;
use serde::Deserialize;

/// Most paths a search returns.
pub const MAX_HITS: usize = 5_000;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchQuery {
    pub text: String,
    pub min_stars: Option<u8>,
    pub rejected: bool,
    pub unrated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHits {
    pub paths: Vec<String>,
    pub capped: bool,
}

/// Keeps the `candidates` that `exists` accepts, in order, at most 5 000. Runs without the
/// database: `exists` touches the disk, which can be slow (an offline network drive).
pub fn filter_hits(candidates: Vec<String>, exists: impl Fn(&str) -> bool) -> SearchHits {
    let mut paths = Vec::new();
    let mut capped = false;
    for path in candidates {
        if !exists(&path) {
            continue;
        }
        if paths.len() == MAX_HITS {
            capped = true;
            break;
        }
        paths.push(path);
    }
    SearchHits { paths, capped }
}

impl Db {
    /// Known files matching `q`, newest first, skipping those `exists` rejects, at most 5 000.
    /// (Holds `self` during the existence checks; callers sharing the database use
    /// [`Db::search_candidates`] and [`filter_hits`].)
    pub fn search(&self, q: &SearchQuery, exists: impl Fn(&str) -> bool) -> Result<SearchHits, MediaError> {
        Ok(filter_hits(self.search_candidates(q)?, exists))
    }

    /// Every known file matching `q`, newest first, without touching the disk. Rows marked
    /// missing (deleted, or gone when their folder was last scanned) are left out.
    pub fn search_candidates(&self, q: &SearchQuery) -> Result<Vec<String>, MediaError> {
        // Last path component of a (lower-cased) path key.
        self.conn.create_scalar_function(
            "basename",
            1,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            |ctx| {
                let s = ctx.get::<String>(0)?;
                Ok(s.rsplit(['\\', '/']).next().unwrap_or("").to_string())
            },
        )?;

        let mut sql = String::from(
            "SELECT f.path FROM files f LEFT JOIN ratings r ON r.file_id = f.id WHERE f.missing_since_ms IS NULL",
        );
        let mut args: Vec<Value> = Vec::new();
        for word in q.text.split_whitespace() {
            let w = key(word);
            sql.push_str(
                " AND (instr(basename(f.path_key), ?) > 0 OR EXISTS (SELECT 1 FROM file_tags ft                  JOIN tags t ON t.id = ft.tag_id WHERE ft.file_id = f.id                  AND substr(t.name_key, 1, length(?)) = ?))",
            );
            args.extend([Value::Text(w.clone()), Value::Text(w.clone()), Value::Text(w)]);
        }
        if let Some(n) = q.min_stars.filter(|n| *n > 0) {
            sql.push_str(" AND COALESCE(r.stars, 0) >= ?");
            args.push(Value::Integer(n.into()));
        }
        if q.rejected {
            sql.push_str(" AND COALESCE(r.rejected, 0) = 1");
        }
        if q.unrated {
            sql.push_str(" AND COALESCE(r.stars, 0) = 0 AND COALESCE(r.rejected, 0) = 0");
        }
        sql.push_str(" ORDER BY f.seen_ms DESC, f.id DESC");

        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(args), |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::FileStat;
    use std::time::Instant;

    fn st() -> FileStat {
        FileStat { size: 1, modified_ms: 2, id: None }
    }

    fn rate(db: &Db, path: &str, stars: u8) {
        db.set_rating(&[(path.to_string(), st())], stars).unwrap();
    }

    fn q(text: &str) -> SearchQuery {
        SearchQuery { text: text.into(), ..Default::default() }
    }

    fn find(db: &Db, q: &SearchQuery) -> Vec<String> {
        let mut p = db.search(q, |_| true).unwrap().paths;
        p.sort();
        p
    }

    #[test]
    fn text_matches_tag_prefix_and_name() {
        let db = Db::open_in_memory().unwrap();
        db.add_tag(&[("C:\\p\\a.jpg".into(), st())], "Ferie").unwrap();
        rate(&db, "C:\\p\\Ferie2.png", 3);
        rate(&db, "C:\\p\\other.png", 3);
        assert_eq!(find(&db, &q("fer")), vec!["C:\\p\\Ferie2.png", "C:\\p\\a.jpg"]);
        // Tag match is a prefix; name match is a substring.
        let erie = find(&db, &q("erie"));
        assert!(erie.contains(&"C:\\p\\Ferie2.png".to_string()));
        assert!(!erie.contains(&"C:\\p\\a.jpg".to_string()));
    }

    #[test]
    fn folder_part_of_path_is_not_matched() {
        let db = Db::open_in_memory().unwrap();
        rate(&db, "C:\\ferie\\z.png", 1);
        assert!(find(&db, &q("ferie")).is_empty());
    }

    #[test]
    fn non_ascii_case_insensitive() {
        let db = Db::open_in_memory().unwrap();
        db.add_tag(&[("C:\\p\\a.jpg".into(), st())], "\u{c5}re").unwrap();
        rate(&db, "C:\\p\\\u{c6}BLE.png", 2);
        assert_eq!(find(&db, &q("\u{e5}re")), vec!["C:\\p\\a.jpg"]);
        assert_eq!(find(&db, &q("\u{e6}bl")), vec!["C:\\p\\\u{c6}BLE.png"]);
    }

    #[test]
    fn words_are_anded() {
        let db = Db::open_in_memory().unwrap();
        db.add_tag(&[("C:\\p\\a.jpg".into(), st())], "ferie").unwrap();
        db.add_tag(&[("C:\\p\\a.jpg".into(), st())], "strand").unwrap();
        db.add_tag(&[("C:\\p\\b.jpg".into(), st())], "ferie").unwrap();
        rate(&db, "C:\\p\\strand.png", 1);
        assert_eq!(find(&db, &q("ferie strand")), vec!["C:\\p\\a.jpg"]);
    }

    #[test]
    fn star_and_reject_filters() {
        let db = Db::open_in_memory().unwrap();
        rate(&db, "C:\\p\\five.jpg", 5);
        rate(&db, "C:\\p\\three.jpg", 3);
        rate(&db, "C:\\p\\four.jpg", 4);
        db.set_rejected(&[("C:\\p\\rej.jpg".into(), st())], true).unwrap();
        db.add_tag(&[("C:\\p\\tagged.jpg".into(), st())], "x").unwrap();
        let s = |min, rejected, unrated| SearchQuery { text: String::new(), min_stars: min, rejected, unrated };
        assert_eq!(find(&db, &s(Some(4), false, false)), vec!["C:\\p\\five.jpg", "C:\\p\\four.jpg"]);
        assert_eq!(find(&db, &s(None, true, false)), vec!["C:\\p\\rej.jpg"]);
        assert_eq!(find(&db, &s(None, false, true)), vec!["C:\\p\\tagged.jpg"]);
        assert_eq!(find(&db, &s(None, false, false)).len(), 5);
    }

    #[test]
    fn missing_files_are_skipped() {
        let db = Db::open_in_memory().unwrap();
        rate(&db, "x", 1);
        rate(&db, "y", 1);
        let hits = db.search(&q(""), |p| p != "x").unwrap();
        assert_eq!(hits.paths, vec!["y"]);
        assert!(!hits.capped);
    }

    #[test]
    fn rows_marked_missing_are_not_candidates() {
        let db = Db::open_in_memory().unwrap();
        rate(&db, "C:\\p\\a.jpg", 1);
        rate(&db, "C:\\p\\b.jpg", 1);
        db.mark_missing("C:\\p", &["C:\\p\\b.jpg".to_string()], 5, |_| false).unwrap();
        assert_eq!(db.search_candidates(&q("")).unwrap(), vec!["C:\\p\\b.jpg"]);
        assert_eq!(db.search(&q(""), |_| true).unwrap().paths, vec!["C:\\p\\b.jpg"]);
    }

    #[test]
    fn filter_hits_skips_missing_and_caps() {
        let many: Vec<String> = (0..MAX_HITS + 2).map(|i| format!("p{i}")).collect();
        let hits = filter_hits(many.clone(), |p| p != "p0");
        assert_eq!((hits.paths.len(), hits.capped, hits.paths[0].as_str()), (MAX_HITS, true, "p1"));
        let hits = filter_hits(many, |p| p != "p0" && p != "p1");
        assert_eq!((hits.paths.len(), hits.capped), (MAX_HITS, false));
    }

    #[test]
    fn newest_first() {
        let db = Db::open_in_memory().unwrap();
        for (i, n) in ["a", "b", "c"].iter().enumerate() {
            db.conn
                .execute(
                    "INSERT INTO files(path, path_key, seen_ms) VALUES (?1, ?1, ?2)",
                    rusqlite::params![n, i as i64],
                )
                .unwrap();
        }
        assert_eq!(db.search(&q(""), |_| true).unwrap().paths, vec!["c", "b", "a"]);
    }

    fn bulk(db: &Db, n: usize) {
        let tx = db.conn.unchecked_transaction().unwrap();
        for i in 0..n {
            let p = format!("C:\\photos\\folder{}\\img{i}.jpg", i % 100);
            tx.execute(
                "INSERT INTO files(path, path_key, seen_ms) VALUES (?1, ?2, ?3)",
                rusqlite::params![p, p.to_lowercase(), i as i64],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO ratings(file_id, stars) VALUES (last_insert_rowid(), ?1)",
                [(i % 6) as i64],
            )
            .unwrap();
        }
        tx.commit().unwrap();
    }

    #[test]
    fn cap_at_5000() {
        let db = Db::open_in_memory().unwrap();
        bulk(&db, 5_001);
        let hits = db.search(&q(""), |_| true).unwrap();
        assert_eq!(hits.paths.len(), 5_000);
        assert!(hits.capped);
        // Exactly 5 000 survivors is not "capped".
        let hits = db.search(&q(""), |p| !p.ends_with("img0.jpg")).unwrap();
        assert_eq!(hits.paths.len(), 5_000);
        assert!(!hits.capped);
    }

    #[test]
    #[cfg_attr(debug_assertions, ignore)]
    fn search_50k_under_200ms() {
        let db = Db::open_in_memory().unwrap();
        bulk(&db, 50_000);
        db.add_tag(&[("C:\\photos\\folder1\\img1.jpg".into(), st())], "holiday").unwrap();
        let start = Instant::now();
        let hits = db.search(&q("img4 hol"), |_| true).unwrap();
        let t1 = start.elapsed();
        let start = Instant::now();
        let all = db.search(&q("img12"), |_| true).unwrap();
        let t2 = start.elapsed();
        println!("search_50k: img4+hol {t1:?} ({} hits), img12 {t2:?} ({} hits)", hits.paths.len(), all.paths.len());
        assert!(t1.as_millis() < 200, "took {t1:?}");
        assert!(t2.as_millis() < 200, "took {t2:?}");
    }
}
