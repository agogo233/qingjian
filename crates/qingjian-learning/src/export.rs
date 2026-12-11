//! 学习数据导出 / 导入：搬哪些文件、归到数据目录的哪一类。
//!
//! 导出包是平铺文件名的 zip（不带目录层级）：PC 按 [`import_area`] 把文件放回 `learning/` 与 `records/`，
//! Android 全平铺在顶层（两个参数传同一个目录即可）。文件即真相——各表启动时整读，拷回去就恢复；
//! 输入日志、剪贴板（可能含密码一类）、AI 用量（换机重新积累）与导入的词库不在清单里。

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::frequency_learner::FrequencyLearner;

/// 学习数据文件的两个归属区；调用方把区映射到实际目录（Android 两区都在顶层）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataArea {
    /// 输入习惯：词频与侧车、造词、码表词、个人 n-gram、按输入串的选择、英文词、敲错表、降权表与个人释义表。
    Learning,

    /// 记录：生词本与它的时间线、输入统计、常用语、面板常用。
    Records,
}

/// 记录区的文件；`phrases.json` 是常用语（JSON 不是 TSV）。
const RECORD_FILES: &[&str] = &[
    "user-vocab.tsv",
    "vocab-log.tsv",
    "usage-hourly.tsv",
    "phrases.json",
    "panel-usage.tsv",
];

/// 个人释义表：一门学习语言一个文件（`user-glossary-<语言>.tsv`），名字不固定，按前缀认。
const GLOSSARY_PREFIX: &str = "user-glossary-";

/// 单文件上限：学习数据都是小文本，超了按错误拒收（防恶意包）。
pub const MAX_IMPORT_FILE: u64 = 64 * 1024 * 1024;

/// 导入结果：收进的文件与被跳过的文件名。
#[derive(Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct ImportReport {
    pub imported: Vec<String>,
    pub skipped: Vec<String>,
}

/// 学习习惯区（词频各表 + 个人释义表）里存在的文件，按文件名排。
pub fn learning_files(learning_dir: &Path) -> Vec<(String, PathBuf)> {
    let mut files = Vec::new();
    for name in FrequencyLearner::FILE_NAMES {
        let path = learning_dir.join(name);
        if path.is_file() {
            files.push((name.to_string(), path));
        }
    }
    if let Ok(entries) = std::fs::read_dir(learning_dir) {
        for entry in entries.flatten() {
            let name = match entry.file_name().into_string().ok() {
                Some(name) => name,
                None => continue,
            };
            if name.starts_with(GLOSSARY_PREFIX)
                && name.ends_with(".tsv")
                && entry.path().is_file()
            {
                files.push((name, entry.path()));
            }
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files
}

/// 记录区里存在的文件。
pub fn records_files(records_dir: &Path) -> Vec<(String, PathBuf)> {
    RECORD_FILES
        .iter()
        .filter_map(|name| {
            let path = records_dir.join(*name);
            path.is_file().then_some((name.to_string(), path))
        })
        .collect()
}

/// 导出的文件清单：学习区 + 记录区，按文件名排；调用方按名字平铺进 zip。
pub fn export_files(learning_dir: &Path, records_dir: &Path) -> Vec<(String, PathBuf)> {
    let mut files = learning_files(learning_dir);
    files.extend(records_files(records_dir));
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files
}

/// 导入包里一个文件归哪个区；`None`（包括带目录层级、`..` 与 `.bak` 之类）导入方照单跳过。
pub fn import_area(name: &str) -> Option<DataArea> {
    if name.is_empty() || name.contains('/') || name.contains('\\') {
        return None;
    }
    if FrequencyLearner::FILE_NAMES.contains(&name)
        || (name.starts_with(GLOSSARY_PREFIX) && name.ends_with(".tsv"))
    {
        return Some(DataArea::Learning);
    }
    if RECORD_FILES.contains(&name) {
        return Some(DataArea::Records);
    }
    None
}

/// 把 `source`（解压后的目录）顶层文件按 [`import_area`] 放进 `learning_dir` / `records_dir`，覆盖同名文件；
/// 认不出的与超限的记进 [`ImportReport`]。
pub fn import_files(learning_dir: &Path, records_dir: &Path, source: &Path) -> ImportReport {
    let mut report = ImportReport::default();
    let Ok(entries) = std::fs::read_dir(source) else {
        return report;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let Some(area) = import_area(name) else {
            report.skipped.push(name.to_string());
            continue;
        };
        let target = match area {
            DataArea::Learning => learning_dir.join(name),
            DataArea::Records => records_dir.join(name),
        };
        let Ok(metadata) = std::fs::metadata(&path) else {
            report.skipped.push(name.to_string());
            continue;
        };
        if metadata.len() > MAX_IMPORT_FILE {
            tracing::warn!(name, "导入的学习文件超限，跳过");
            report.skipped.push(name.to_string());
            continue;
        }
        let parent = target.parent().unwrap();
        match std::fs::create_dir_all(parent).and_then(|()| std::fs::copy(&path, &target)) {
            Ok(()) => report.imported.push(name.to_string()),
            Err(error) => {
                tracing::warn!(target = %target.display(), %error, "导入的学习文件写不进");
                report.skipped.push(name.to_string());
            }
        }
    }
    report
}

/// 数据目录里会随学习数据变动的文件快照（路径、mtime、长度）：输入法进程拿它与上一拍比，
/// 发现外部改动（设置程序导入）就重读各表。只认清单里的文件——原子写的临时文件
/// （`.<名>.tmp-<pid>`）、`*.bak` 旧备份、输入日志与 AI 用量都不算。
pub fn learning_snapshot(
    learning_dir: &Path,
    records_dir: &Path,
) -> Vec<(PathBuf, Option<SystemTime>, u64)> {
    export_files(learning_dir, records_dir)
        .into_iter()
        .map(|(_, path)| {
            let metadata = std::fs::metadata(&path).ok();
            let stamp = metadata
                .as_ref()
                .and_then(|metadata| metadata.modified().ok());
            let len = metadata.map(|metadata| metadata.len()).unwrap_or_default();
            (path, stamp, len)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "qingjian-learning-export-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_data(root: &Path) -> (PathBuf, PathBuf) {
        let learning = root.join("learning");
        let records = root.join("records");
        for name in [
            "user.tsv",
            "user-days.tsv",
            "user-code-words.tsv",
            "user-glossary-ja.tsv",
        ] {
            std::fs::create_dir_all(&learning).unwrap();
            std::fs::write(learning.join(name), "x").unwrap();
        }
        for name in ["user-vocab.tsv", "usage-hourly.tsv", "phrases.json"] {
            std::fs::create_dir_all(&records).unwrap();
            std::fs::write(records.join(name), "x").unwrap();
        }
        // 不在清单里的：输入日志、AI 用量、剪贴板与原子写临时文件
        std::fs::write(records.join("input-log.jsonl"), "x").unwrap();
        std::fs::write(records.join("api-usage.json"), "x").unwrap();
        std::fs::write(records.join("clipboard.jsonl"), "x").unwrap();
        std::fs::write(learning.join("user.tsv.bak"), "x").unwrap();
        (learning, records)
    }

    #[test]
    fn export_lists_only_manifest_files_sorted() {
        let root = temp("export");
        let (learning, records) = make_data(&root);
        let names: Vec<String> =
            export_files(&learning, &records).into_iter().map(|(name, _)| name).collect();
        assert_eq!(
            names,
            [
                "phrases.json",
                "usage-hourly.tsv",
                "user-code-words.tsv",
                "user-days.tsv",
                "user-glossary-ja.tsv",
                "user-vocab.tsv",
                "user.tsv",
            ]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn import_area_maps_names_and_rejects_paths() {
        assert_eq!(import_area("user.tsv"), Some(DataArea::Learning));
        assert_eq!(import_area("user-choices.tsv"), Some(DataArea::Learning));
        assert_eq!(
            import_area("user-glossary-ja.tsv"),
            Some(DataArea::Learning)
        );
        assert_eq!(import_area("user-vocab.tsv"), Some(DataArea::Records));
        assert_eq!(import_area("phrases.json"), Some(DataArea::Records));
        // 带层级的、`.bak`、清单外的都拒
        for name in [
            "../evil.tsv",
            "a/user.tsv",
            "user\\tsv",
            "user.tsv.bak",
            "api-usage.json",
            "input-log.jsonl",
            "clipboard.jsonl",
        ] {
            assert_eq!(import_area(name), None, "{name}");
        }
    }

    #[test]
    fn import_copies_manifest_files_and_reports_the_rest() {
        let root = temp("import");
        let (learning, records) = make_data(&root);
        let source = root.join("source");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(source.join("user.tsv"), "new").unwrap();
        std::fs::write(source.join("user-glossary-en.tsv"), "new").unwrap();
        std::fs::write(source.join("junk.txt"), "x").unwrap();
        std::fs::write(source.join("user-days.tsv.bak"), "x").unwrap();

        let report = import_files(&learning, &records, &source);
        let mut imported = report.imported.clone();
        imported.sort();
        assert_eq!(
            imported,
            ["user-glossary-en.tsv", "user.tsv"]
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>()
        );
        let mut skipped = report.skipped.clone();
        skipped.sort();
        assert_eq!(skipped, ["junk.txt", "user-days.tsv.bak"]);
        assert_eq!(
            std::fs::read_to_string(learning.join("user.tsv")).unwrap(),
            "new"
        );
        assert!(learning.join("user-glossary-en.tsv").is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn snapshot_tracks_only_manifest_files() {
        let root = temp("snapshot");
        let (learning, records) = make_data(&root);
        let before = learning_snapshot(&learning, &records);
        assert_eq!(before.len(), 7, "清单外的文件不进快照");
        std::fs::write(learning.join("user.tsv"), "longer").unwrap();
        let after = learning_snapshot(&learning, &records);
        assert_ne!(before, after);
        let _ = std::fs::remove_dir_all(&root);
    }
}
