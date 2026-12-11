//! 「高级」页的学习数据：打包导出到桌面、从 zip 导入（覆盖、先备份）。
//! 导出的清单与归位规则在 `qingjian_learning::export`（与安卓共用）；包是平铺文件名的 zip，
//! 跨平台互认——安卓导出的包在 PC 能导入，反过来也一样。

use std::path::PathBuf;

use qingjian_learning::{MAX_IMPORT_FILE, export_files, import_area};

use crate::i18n::{tr, tr_args};
use crate::system::action::{desktop, reveal, today};
use crate::system::paths;

use super::Settings;

/// 备份文件名（与配置导入先例同款：固定名、覆盖式，只留导入前最后一版）。
const BACKUP_FILE: &str = "learning-data-backup-before-import.zip";

impl Settings {
    /// 打包学习数据到桌面的 `qingjian-data-<日期>.zip`，在文件管理器里选中它。
    pub(super) fn export_learning_data(&mut self) {
        let result = export_learning_data();
        self.notice = Some((
            "learning-data",
            match result {
                Ok(path) => {
                    reveal(&path);
                    tr_args("action.learning_exported", &[("path", &path.display())])
                }
                Err(error) => error,
            },
        ));
    }

    /// 导入是覆盖：第一下只把按钮换成确认并提示，再点一次才选文件。
    pub(super) fn import_learning_data(&mut self) {
        if !self.import_learning_armed {
            self.import_learning_armed = true;
            self.notice = Some(("learning-data", tr("learning.confirm_import").to_owned()));
            return;
        }
        self.import_learning_armed = false;
        #[cfg(windows)]
        {
            self.pick.start(
                crate::jobs::pick::Pick::LearningData,
                self.window.as_ref(),
                self.waker.clone(),
            );
            return;
        }
        #[cfg(not(windows))]
        {
            let Some(source) = self
                .file_dialog()
                .set_title(tr("learning.import_title"))
                .add_filter(tr("learning.file_filter"), &["zip"])
                .add_filter(tr("import.all_files"), &["*"])
                .pick_file()
            else {
                return;
            };
            self.merge_import_learning(source);
        }
    }

    /// 选好的 zip 接着做：导入结果写回同一行。
    pub(super) fn merge_import_learning(&mut self, source: PathBuf) {
        let result = import_learning_data(&source);
        let text = match result {
            Ok(text) => text,
            Err(error) => error,
        };
        self.notice = Some(("learning-data", text));
    }
}

/// 打包学习数据到桌面；没有可导出的文件、找不到桌面都算失败。
fn export_learning_data() -> Result<PathBuf, String> {
    let dirs = paths::user_dirs().ok_or(tr("common.no_data_dir"))?;
    let files = export_files(&dirs.learning(), &dirs.records());
    if files.is_empty() {
        return Err(tr("action.no_learning_data").to_owned());
    }
    let target = desktop()
        .ok_or(tr("action.no_desktop"))?
        .join(format!("qingjian-data-{}.zip", today()));
    let _ = std::fs::remove_file(&target);
    write_zip(&target, &files)?;
    tracing::info!(zip = %target.display(), "用户导出学习数据");
    Ok(target)
}

/// 从 zip 导入学习数据：只收顶层的、清单认得出的文件，按清单归位、覆盖同名文件；
/// 动手前把现有数据备份成数据目录根的 `learning-data-backup-before-import.zip`。
/// 跑着的输入法进程一拍内自己重读。
fn import_learning_data(package: &std::path::Path) -> Result<String, String> {
    use qingjian_learning::import_files;

    let dirs = paths::user_dirs().ok_or(tr("common.no_data_dir"))?;
    let backed_up = backup_existing(&dirs);
    // 解进每次唯一的临时目录，离开作用域清掉
    let staging = std::env::temp_dir().join(format!(
        "qingjian-learning-import-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default()
    ));
    std::fs::create_dir_all(&staging)
        .map_err(|error| tr_args("learning.cant_write", &[("error", &error)]))?;
    struct DropDir(PathBuf);
    impl Drop for DropDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _staging = DropDir(staging.clone());
    // 只解清单认得出的顶层文件：带 `..` 的进不来（`enclosed_name` 挡）、带路径层级的不是顶层、
    // 清单外的与超限的都不收
    let file = std::fs::File::open(package).map_err(|error| {
        tr_args("learning.cant_read_zip", &[("error", &error)])
    })?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|error| tr_args("learning.bad_zip", &[("error", &error)]))?;
    let mut extracted = 0;
    for i in 0..archive.len() {
        let mut entry =
            archive.by_index(i).map_err(|error| tr_args("learning.bad_zip", &[("error", &error)]))?;
        let Some(name) = entry.enclosed_name().and_then(|name| name.to_str().map(ToOwned::to_owned))
        else {
            continue;
        };
        if name.contains('/') || !entry.is_file() || entry.size() > MAX_IMPORT_FILE {
            continue;
        }
        if import_area(&name).is_none() {
            continue;
        }
        // 白名单名字里仍可能夹带 Windows 文件名非法字符（如 `user-glossary-a:b.tsv`），
        // 命中就跳过，免得 File::create 报 os error 123 拖垮整包导入
        if name
            .chars()
            .any(|c| c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
        {
            continue;
        }
        let mut out = std::fs::File::create(staging.join(&name))
            .map_err(|error| tr_args("learning.cant_write", &[("error", &error)]))?;
        std::io::copy(&mut entry, &mut out)
            .map_err(|error| tr_args("learning.cant_write", &[("error", &error)]))?;
        extracted += 1;
    }
    if extracted == 0 {
        return Err(tr("learning.nothing_in_package").to_owned());
    }
    let report = import_files(&dirs.learning(), &dirs.records(), &staging);
    if report.imported.is_empty() {
        return Err(tr("learning.nothing_in_package").to_owned());
    }
    if !backed_up {
        tracing::warn!("学习数据导入成功，但备份没写成");
    }
    Ok(tr_args(
        "learning.imported",
        &[("n", &report.imported.len()), ("skipped", &report.skipped.len())],
    ))
}

/// 导入前的备份：现有清单文件原样打进固定名 zip（覆盖），返回备份成没有；写不进去不挡导入（只记日志）。
fn backup_existing(dirs: &qingjian_platform::UserDirs) -> bool {
    let files = export_files(&dirs.learning(), &dirs.records());
    if files.is_empty() {
        return true;
    }
    let target = dirs.root().join(BACKUP_FILE);
    match write_zip(&target, &files) {
        Ok(()) => {
            tracing::info!(zip = %target.display(), "学习数据已备份");
            true
        }
        Err(error) => {
            tracing::warn!(%error, "学习数据没备份成（导入照做）");
            false
        }
    }
}

/// 写平铺 zip；条目不带目录层级，与安卓导出的包同构。
fn write_zip(target: &std::path::Path, files: &[(String, PathBuf)]) -> Result<(), String> {
    let out = std::fs::File::create(target).map_err(|error| tr_args("learning.cant_write", &[("error", &error)]))?;
    let mut writer = zip::ZipWriter::new(out);
    for (name, source) in files {
        let mut source = std::fs::File::open(source)
            .map_err(|error| tr_args("learning.cant_read", &[("error", &error)]))?;
        writer
            .start_file(name, zip::write::SimpleFileOptions::default())
            .map_err(|error| tr_args("learning.cant_write", &[("error", &error)]))?;
        std::io::copy(&mut source, &mut writer)
            .map_err(|error| tr_args("learning.cant_write", &[("error", &error)]))?;
    }
    writer
        .finish()
        .map(|_| ())
        .map_err(|error| tr_args("learning.cant_write", &[("error", &error)]))
}
