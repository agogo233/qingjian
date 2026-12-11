//! 弹一次「选文件」框：Windows 上放后台线程，避开 `WndProc` 里同步弹模态对话框引发的卡死。
//! 弹框不挂主窗口（主窗口被自绘标题栏改过消息处理，挂上去系统对话框弹不出来），独立弹出；
//! 选中或取消后叫醒窗口，主线程在 `App::wake` 里经 [`PickJob::finish`] 接续。
//! 其他平台在主线程同步弹、不走这里（调用方直接弹框并接着做）。

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use bamboo_slip::{ParentWindow, Waker};

use crate::i18n::tr;

/// 选中后主线程接着做什么。
#[derive(Clone, Copy, Debug)]
pub enum Pick {
    /// 「自定义短语」页：并进现有短语。
    Phrases,

    /// 「高级」页：并进设置。
    Config,

    /// 「高级」页：从 zip 导入学习数据。
    LearningData,
}

#[derive(Default)]
pub struct PickJob {
    /// `None` 仍在弹；`Some(None)` 用户取消；`Some(Some((pick, path)))` 选好了。
    result: Arc<Mutex<Option<Option<(Pick, PathBuf)>>>>,

    /// 弹框进行中：再点一次导入就别再弹一个（按钮没有禁用态）。
    running: bool,
}

impl PickJob {
    /// 在后台线程弹一次「选文件」框（独立弹出、不挂主窗口）；选中或取消后叫醒窗口。
    pub fn start(&mut self, pick: Pick, parent: Option<&ParentWindow>, waker: Option<Waker>) {
        if self.running {
            return;
        }
        self.running = true;
        let result = Arc::clone(&self.result);
        // 本模块只在 Windows 编译：弹框独立弹出，`parent` 仅留着让调用方少改。
        let _ = parent;
        std::thread::spawn(move || {
            // 弹框 panic 也要落结果并叫醒窗口：别让「导入」按钮永远停在进行中。
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                let started = std::time::Instant::now();
                let outcome = dialog(pick)
                    .add_filter(tr("import.all_files"), &["*"])
                    .pick_file()
                    .map(|path| (pick, path));
                tracing::info!(
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    picked = outcome.is_some(),
                    "选文件: 后台对话框返回"
                );
                outcome
            }))
            .unwrap_or_else(|payload| {
                let detail = payload
                    .downcast_ref::<&str>()
                    .copied()
                    .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                    .unwrap_or("未知 panic");
                tracing::error!(?pick, detail, "选文件: 后台弹框线程 panic");
                None
            });
            if let Ok(mut slot) = result.lock() {
                *slot = Some(outcome);
            }
            if let Some(waker) = waker {
                waker.wake();
            }
        });
    }

    /// 后台弹框的结果：`None` 仍在弹；`Some(None)` 用户取消；`Some(Some((pick, path)))` 选好了。
    pub fn finish(&mut self) -> Option<Option<(Pick, PathBuf)>> {
        let outcome = self.result.lock().ok()?.take()?;
        self.running = false;
        Some(outcome)
    }
}

/// 按要导入的东西配好文件对话框（标题、筛选）；独立弹出、不挂主窗口（见模块注释）。
fn dialog(pick: Pick) -> rfd::FileDialog {
    let base = rfd::FileDialog::new();
    match pick {
        Pick::Phrases => base
            .set_title(tr("phrases.import_title"))
            .add_filter(tr("phrases.file_filter"), &["toml", "txt", "tsv"]),
        Pick::Config => base
            .set_title(tr("transfer.import_title"))
            .add_filter(tr("transfer.file_filter"), &["toml"]),
        Pick::LearningData => base.set_title(tr("learning.import_title")).add_filter(
            tr("learning.file_filter"),
            &["zip"],
        ),
    }
}
