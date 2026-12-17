//! Remote file names.
//!
//! A backup is stored as `{stem}.tar` + `{stem}.json`, where the stem reads
//! `{date}_{name}_{id}`, e.g. `2026-12-15_10.00_Automatic_backup_2026.12.0_1a2b3c4d`:
//! the date first, so that the files sort by date in Proton Drive, and the id
//! last, after the final `_`, so that the bridge finds a backup from its id.
//! Files named `{id}.tar` / `{id}.json` (before 0.4.0) are still read.

use serde_json::Value;

/// Longest name part kept, in characters.
const MAX_NAME: usize = 80;

/// Stem of the remote files of backup `id`, built from its metadata.
pub fn stem(id: &str, meta: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(date) = meta.get("date").and_then(Value::as_str).and_then(date) {
        parts.push(date);
    }
    if let Some(name) = meta.get("name").and_then(Value::as_str).map(sanitize) {
        if !name.is_empty() {
            parts.push(name);
        }
    }
    parts.push(id.to_owned());
    parts.join("_")
}

/// Id of the backup stored under `stem`: what follows the last `_`.
pub fn id_of(stem: &str) -> &str {
    stem.rsplit_once('_').map_or(stem, |(_, id)| id)
}

/// Among `names`, those of the files of backup `id` with extension `ext`.
pub fn find<'a>(
    names: &'a [String],
    id: &'a str,
    ext: &'a str,
) -> impl Iterator<Item = &'a String> {
    names.iter().filter(move |n| {
        n.strip_suffix(ext)
            .and_then(|s| s.strip_suffix('.'))
            .is_some_and(|s| id_of(s) == id)
    })
}

/// `2026-12-15T10:00:00.000+01:00` → `2026-12-15_10.00`, the time Home
/// Assistant wrote (local time).
fn date(iso: &str) -> Option<String> {
    let d = iso.get(..16)?;
    let ok = d.char_indices().all(|(i, c)| match i {
        4 | 7 => c == '-',
        10 => c == 'T' || c == ' ',
        13 => c == ':',
        _ => c.is_ascii_digit(),
    });
    ok.then(|| format!("{}_{}.{}", &d[..10], &d[11..13], &d[14..16]))
}

/// Letters, digits, `-` and `.` are kept; any run of other characters
/// becomes one `_`.
fn sanitize(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars().take(MAX_NAME) {
        if c.is_alphanumeric() || c == '-' || c == '.' {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('_') {
            out.push('_');
        }
    }
    out.trim_end_matches('_').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn full_stem() {
        let meta = json!({
            "name": "Automatic backup 2026.12.0",
            "date": "2026-12-15T10:00:42.123+01:00",
        });
        assert_eq!(
            stem("1a2b3c4d", &meta),
            "2026-12-15_10.00_Automatic_backup_2026.12.0_1a2b3c4d"
        );
    }

    #[test]
    fn odd_names() {
        let meta = json!({"name": " Sauvegarde / été : test! ", "date": "bad"});
        assert_eq!(stem("x1", &meta), "Sauvegarde_été_test_x1");
        assert_eq!(stem("x1", &json!({"name": "///"})), "x1");
        assert_eq!(stem("x1", &json!({})), "x1");
        let long = "a".repeat(200);
        assert_eq!(stem("x1", &json!({"name": long})).len(), MAX_NAME + 3);
    }

    #[test]
    fn ids() {
        assert_eq!(
            id_of("2026-12-15_10.00_Automatic_backup_1a2b3c4d"),
            "1a2b3c4d"
        );
        assert_eq!(id_of("1a2b3c4d"), "1a2b3c4d");
    }

    #[test]
    fn finds_new_and_old_names() {
        let names: Vec<String> = [
            "2026-12-15_10.00_Backup_abc.tar",
            "2026-12-15_10.00_Backup_abc.json",
            "abc.tar",
            "xabc.tar",
            "Backup_abcd.tar",
            "abc.tar.json",
        ]
        .map(String::from)
        .into();
        let tars: Vec<_> = find(&names, "abc", "tar").collect();
        assert_eq!(tars, ["2026-12-15_10.00_Backup_abc.tar", "abc.tar"]);
        let jsons: Vec<_> = find(&names, "abc", "json").collect();
        assert_eq!(jsons, ["2026-12-15_10.00_Backup_abc.json"]);
    }
}
