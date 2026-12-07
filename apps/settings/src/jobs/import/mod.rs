//! 导入词库、码表：转换放后台线程（大的 Rime 词库要转好几秒，不冻主线程）；Windows 上连同选文件
//! 弹框一并放后台线程，避开 `WndProc` 模态重入卡死。弹框不挂主窗口（主窗口被自绘标题栏改过消息
//! 处理，挂上去系统对话框弹不出来），独立弹出。转完叫醒窗口。
//! 词库只有一个入口：第二列是形码编码的（五笔词库）自动改存成形码词库，跟方案的码表合用。

mod report;
mod target;

pub use report::Report;
pub use target::CodeTarget;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use bamboo_slip::{ParentWindow, Waker};
use qingjian_dictionary::import::{ImportedDictionary, import_code_words};
use qingjian_dictionary::{Dictionary, DictionaryError, import, import_aux_code_table};

use crate::i18n::{tr, tr_args};
use crate::library::Kind;

/// 导入结果里每类跳过的词最多列几个。
const MAX_SKIPPED_SHOWN: usize = 5;

#[derive(Default)]
pub struct ImportJob {
    /// `None` 仍在跑；`Some(None)` 用户取消了；`Some(Some(report))` 完成。
    result: Arc<Mutex<Option<Option<Report>>>>,

    running: Option<Kind>,
}

impl ImportJob {
    pub fn running(&self) -> Option<Kind> {
        self.running
    }

    /// 弹出文件选择窗口；没选就算了。Windows 上弹框与转换一并放后台线程，避开 `WndProc` 里同步
    /// 弹模态对话框引发的卡死；弹框独立弹出、不挂主窗口（同 [`dialog`] 注释）。选中或取消后由
    /// [`Self::finish`] 接续。
    pub fn start(
        &mut self,
        kind: Kind,
        code: CodeTarget,
        parent: Option<&ParentWindow>,
        waker: Option<Waker>,
    ) -> Result<bool, String> {
        let dir = kind.user_dir().ok_or(tr("common.no_data_dir"))?;
        let words_dir = Kind::CodeWords.user_dir().ok_or(tr("common.no_data_dir"))?;

        #[cfg(windows)]
        {
            self.running = Some(kind);
            let result = Arc::clone(&self.result);
            let parent = parent.cloned();
            std::thread::spawn(move || {
                // 无论弹框还是转换 panic，都把结果落回去并叫醒窗口：按钮不能永远停在「导入中…」。
                let outcome =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                        let started = std::time::Instant::now();
                        let outcome = dialog(kind, parent.as_ref())
                            .add_filter(tr("import.all_files"), &["*"])
                            .pick_files()
                            .map(|sources| run(kind, &sources, &dir, &words_dir, &code));
                        tracing::info!(
                            elapsed_ms = started.elapsed().as_millis() as u64,
                            picked = outcome.is_some(),
                            "导入: 后台选文件对话框返回"
                        );
                        outcome
                    }))
                    .unwrap_or_else(|payload| {
                        let detail = payload
                            .downcast_ref::<&str>()
                            .copied()
                            .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                            .unwrap_or("未知 panic");
                        tracing::error!(?kind, detail, "导入: 后台弹框/转换线程 panic");
                        None
                    });
                if let Ok(mut slot) = result.lock() {
                    *slot = Some(outcome);
                }
                if let Some(waker) = waker {
                    waker.wake();
                }
            });
            return Ok(true);
        }

        #[cfg(not(windows))]
        {
            let Some(sources) = dialog(kind, parent)
                .add_filter(tr("import.all_files"), &["*"])
                .pick_files()
            else {
                return Ok(false);
            };
            self.running = Some(kind);
            let result = Arc::clone(&self.result);
            std::thread::spawn(move || {
                let report = run(kind, &sources, &dir, &words_dir, &code);
                if let Ok(mut slot) = result.lock() {
                    *slot = Some(Some(report));
                }
                if let Some(waker) = waker {
                    waker.wake();
                }
            });
            Ok(true)
        }
    }

    /// 后台弹框与转换的结果：`None` 仍在跑；`Some(None)` 用户取消了；`Some(Some(report))` 完成。
    pub fn finish(&mut self) -> Option<Option<Report>> {
        let outcome = self.result.lock().ok()?.take()?;
        self.running = None;
        Some(outcome)
    }
}

/// 按导入类型配好文件对话框（筛选、标题）。Windows 上不挂主窗口（主窗口被自绘标题栏改过消息
/// 处理，挂上去系统对话框弹不出来），独立弹出；其他平台挂到主窗口下。
fn dialog(kind: Kind, parent: Option<&ParentWindow>) -> rfd::FileDialog {
    #[cfg(not(windows))]
    let base = match parent {
        Some(parent) => rfd::FileDialog::new().set_parent(parent),
        None => rfd::FileDialog::new(),
    };
    #[cfg(windows)]
    let base = {
        let _ = parent;
        rfd::FileDialog::new()
    };
    match kind {
        Kind::Dictionary | Kind::CodeWords => base
            .add_filter(
                tr("import.dictionary_files"),
                &["tsv", "txt", "yaml", "yml", "scel", "qj", "qjz"],
            )
            .set_title(tr("dictionaries.import")),
        Kind::CodeTable => base
            .add_filter(tr("import.code_table_files"), &["yaml", "yml", "qj"])
            .set_title(tr("input.import_code_table")),
    }
}

fn run(kind: Kind, sources: &[PathBuf], dir: &Path, words_dir: &Path, code: &CodeTarget) -> Report {
    let mut imported = Vec::new();
    let mut lines = Vec::new();
    // 无读音词表按随包词库派生读音：只在词库这一路用得上，也只在这一路读一次
    let references = (kind == Kind::Dictionary).then(crate::library::reference_dictionaries);
    let borrowed: Vec<&Dictionary> = references.iter().flatten().collect();
    for source in sources {
        let file = source.file_name().map_or_else(
            || source.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        );
        let outcome = match kind {
            Kind::Dictionary => match import::import_dictionary(source, dir, &borrowed) {
                Err(DictionaryError::CodeWords) => import_code_words(source, words_dir, &code.id)
                    .map(|done| {
                        (
                            done.path,
                            tr_args(
                                "import.merged",
                                &[
                                    ("name", &done.name),
                                    ("n", &done.entries),
                                    ("code", &code.label),
                                ],
                            ),
                        )
                    }),
                other => other.map(|done| {
                    let line = dictionary_line(&done);
                    (done.imported.path, line)
                }),
            },
            Kind::CodeWords => match import::import(source, dir) {
                Err(DictionaryError::CodeWords) => import_code_words(source, words_dir, &code.id)
                    .map(|done| {
                        (
                            done.path,
                            tr_args(
                                "import.merged",
                                &[
                                    ("name", &done.name),
                                    ("n", &done.entries),
                                    ("code", &code.label),
                                ],
                            ),
                        )
                    }),
                imported => imported.map(|done| {
                    (
                        done.path,
                        tr_args(
                            "import.imported",
                            &[("name", &done.name), ("n", &done.entries)],
                        ),
                    )
                }),
            },
            Kind::CodeTable => import_aux_code_table(source, dir).map(|done| {
                let report = done.report;
                (
                    done.path,
                    tr_args(
                        "import.code_table_report",
                        &[
                            ("name", &done.name),
                            ("read", &report.read),
                            ("with_code", &report.with_code),
                            ("no_code", &report.no_code),
                            ("skipped", &report.skipped),
                        ],
                    ),
                )
            }),
        };
        match outcome {
            Ok((path, line)) => {
                if let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) {
                    imported.push(stem.to_owned());
                }
                lines.push(line);
            }
            Err(DictionaryError::NoCodeEntries) => {
                lines.push(tr_args("import.no_codes", &[("file", &file)]));
            }
            Err(DictionaryError::NoWordEntries) => {
                lines.push(tr_args("import.no_words", &[("file", &file)]));
            }
            Err(DictionaryError::Corrupt(_) | DictionaryError::Line { .. })
                if kind != Kind::CodeTable =>
            {
                tracing::warn!(source = %source.display(), "导入失败，格式不对");
                lines.push(tr_args("import.bad_format", &[("file", &file)]));
            }
            Err(error) => {
                tracing::warn!(source = %source.display(), %error, "导入失败");
                lines.push(tr_args(
                    "import.failed",
                    &[("file", &file), ("error", &error)],
                ));
            }
        }
    }
    Report {
        kind,
        imported,
        lines,
    }
}

/// 词库导入的结果行：无读音词表附上跳过的条数与几个词，普通词库只写条数。
fn dictionary_line(done: &ImportedDictionary) -> String {
    let imported = &done.imported;
    let mut line = tr_args(
        "import.imported",
        &[("name", &imported.name), ("n", &imported.entries)],
    );
    let Some(report) = &done.report else {
        return line;
    };
    if report.unknown.is_empty() {
        return line;
    }
    let shown: Vec<&str> = report
        .unknown
        .iter()
        .take(MAX_SKIPPED_SHOWN)
        .map(String::as_str)
        .collect();
    line.push_str(&tr_args(
        "import.skipped",
        &[
            ("n", &report.unknown.len()),
            ("words", &shown.join(tr("common.list_separator"))),
            (
                "more",
                &if report.unknown.len() > MAX_SKIPPED_SHOWN {
                    "…"
                } else {
                    ""
                },
            ),
        ],
    ));
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use qingjian_dictionary::import::{Imported, Report};

    fn done(report: Option<Report>) -> ImportedDictionary {
        ImportedDictionary {
            imported: Imported {
                path: PathBuf::from("dicts/names.qj"),
                name: "names".to_owned(),
                entries: 12,
            },
            report,
        }
    }

    #[test]
    fn word_list_results_mention_the_skipped_words() {
        bamboo_slip_i18n::pin_locale("zh-Hans");
        assert_eq!(dictionary_line(&done(None)), "已导入「names」，12 条");
        let known = Report {
            words: 12,
            unknown: Vec::new(),
        };
        assert_eq!(
            dictionary_line(&done(Some(known))),
            "已导入「names」，12 条"
        );
        let unknown = ["囧一", "囧二", "囧三", "囧四", "囧五", "囧六"]
            .map(str::to_owned)
            .to_vec();
        assert_eq!(
            dictionary_line(&done(Some(Report { words: 12, unknown }))),
            "已导入「names」，12 条；6 条跳过（字不在随包词库）：囧一、囧二、囧三、囧四、囧五…"
        );
    }
}
