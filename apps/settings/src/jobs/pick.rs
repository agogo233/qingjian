//! 弹一次「选文件」框：Windows 上放后台线程并绑主窗口句柄（[`ParentWindow`]），避开 `WndProc`
//! 里同步弹模态对话框引发的卡死；选中或取消后叫醒窗口，主线程在 `App::wake` 里经 [`PickJob::finish`]
//! 接续。其他平台在主线程同步弹、不走这里（调用方直接弹框并接着做）。

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use bamboo_slip::{ParentWindow, Waker};

use crate::i18n::tr;

/// 选中后主线程接着做什么。
#[derive(Clone, Copy)]
pub enum Pick {
    /// 「自定义短语」页：并进现有短语。
    Phrases,

    /// 「高级」页：并进设置。
    Config,
}

#[derive(Default)]
pub struct PickJob {
    /// `None` 仍在弹；`Some(None)` 用户取消；`Some(Some((pick, path)))` 选好了。
    result: Arc<Mutex<Option<Option<(Pick, PathBuf)>>>>,

    /// 弹框进行中：再点一次导入就别再弹一个（按钮没有禁用态）。
    running: bool,
}

impl PickJob {
    /// 在后台线程弹一次「选文件」框并绑定主窗口句柄；选中或取消后叫醒窗口。
    pub fn start(&mut self, pick: Pick, parent: Option<&ParentWindow>, waker: Option<Waker>) {
        if self.running {
            return;
        }
        self.running = true;
        let result = Arc::clone(&self.result);
        let parent = parent.cloned();
        std::thread::spawn(move || {
            let outcome = dialog(pick, parent.as_ref())
                .add_filter(tr("import.all_files"), &["*"])
                .pick_file()
                .map(|path| (pick, path));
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

/// 按要导入的东西配好文件对话框（标题、筛选），并挂到主窗口下。
fn dialog(pick: Pick, parent: Option<&ParentWindow>) -> rfd::FileDialog {
    let base = match parent {
        Some(parent) => rfd::FileDialog::new().set_parent(parent),
        None => rfd::FileDialog::new(),
    };
    match pick {
        Pick::Phrases => base
            .set_title(tr("phrases.import_title"))
            .add_filter(tr("phrases.file_filter"), &["toml", "txt", "tsv"]),
        Pick::Config => base
            .set_title(tr("transfer.import_title"))
            .add_filter(tr("transfer.file_filter"), &["toml"]),
    }
}
