//! 自定义短语的编辑卡片（打开、关闭、存回配置）与导入导出。

use std::path::PathBuf;

use bamboo_slip::TextEdit;
use qingjian_core::CustomPhrase;
use qingjian_core::custom_phrase::{DEFAULT_WEIGHT, merge_imported, parse_weight};
use qingjian_platform::{Config, export_phrases, import_phrases};

use super::Settings;
use crate::i18n::{tr, tr_args};
#[cfg(windows)]
use crate::jobs::pick::Pick;
use crate::message::FieldId;
use crate::phrase_editor::PhraseEditor;

impl Settings {
    pub(super) fn open_phrase(&mut self, index: Option<usize>) {
        let (editor, code, weight, text) =
            match index.and_then(|i| Some((i, self.config.custom_phrases.get(i)?))) {
                Some((i, phrase)) => (
                    PhraseEditor::edit(i, phrase),
                    phrase.code.clone(),
                    phrase.weight,
                    phrase.text.clone(),
                ),
                None => (
                    PhraseEditor::new(),
                    String::new(),
                    DEFAULT_WEIGHT,
                    String::new(),
                ),
            };
        self.fields.insert(FieldId::PhraseCode, TextEdit::new(code));
        self.fields
            .insert(FieldId::PhraseWeight, TextEdit::new(weight.to_string()));
        self.fields
            .insert(FieldId::PhraseText, TextEdit::multiline(text));
        self.phrase = Some(editor);
    }

    pub(super) fn close_phrase(&mut self) {
        self.phrase = None;
        self.fields.remove(&FieldId::PhraseCode);
        self.fields.remove(&FieldId::PhraseWeight);
        self.fields.remove(&FieldId::PhraseText);
    }

    /// 存卡片（`delete` 时删掉这条）：整张表校验写回，失败把原因留在卡片里。
    pub(super) fn save_phrase(&mut self, delete: bool) {
        let Some(editor) = self.phrase.clone() else {
            return;
        };
        let phrase = if delete {
            Ok(None)
        } else {
            self.phrase_draft(&editor).map(Some)
        };
        let saved = phrase
            .and_then(|phrase| editor.apply(&self.config.custom_phrases, phrase))
            .and_then(|list| self.write_phrases(&list));
        match saved {
            Ok(()) => self.close_phrase(),
            Err(error) => {
                if let Some(editor) = self.phrase.as_mut() {
                    editor.error = Some(error);
                    editor.confirm_delete = false;
                }
            }
        }
    }

    /// 列表里直接删掉第 i 条；删成了就把正编辑它的卡片关掉。
    pub(super) fn remove_phrase(&mut self, index: usize) {
        if index >= self.config.custom_phrases.len() {
            return;
        }
        let mut list = self.config.custom_phrases.clone();
        list.remove(index);
        if let Err(error) = self.write_phrases(&list) {
            self.notice = Some(("phrases", error));
            return;
        }
        if self.phrase.as_ref().is_some_and(|editor| editor.index == Some(index)) {
            self.close_phrase();
        }
    }

    /// 卡片里填的这一条；权重不是范围内的整数时报错。
    fn phrase_draft(&self, editor: &PhraseEditor) -> Result<CustomPhrase, String> {
        let field = |id| {
            self.fields
                .get(&id)
                .map(|edit: &TextEdit| edit.text().to_owned())
                .unwrap_or_default()
        };
        Ok(CustomPhrase {
            code: field(FieldId::PhraseCode).trim().to_owned(),
            text: field(FieldId::PhraseText),
            weight: parse_weight(&field(FieldId::PhraseWeight))?,
            enabled: editor.enabled,
        })
    }

    /// 选一个导出的短语文件（或「文字、Tab、输入码」一行一条的文本），短语并进现有的；同码同文本的不重复加。
    /// Windows 上弹框放后台线程（独立弹出、不挂主窗口），选完在 `App::wake` 里接续 [`Self::merge_phrases`]。
    pub(super) fn import_phrases(&mut self) {
        #[cfg(windows)]
        {
            self.pick
                .start(Pick::Phrases, self.window.as_ref(), self.waker.clone());
            return;
        }
        #[cfg(not(windows))]
        {
            let Some(source) = self
                .file_dialog()
                .set_title(tr("phrases.import_title"))
                .add_filter(tr("phrases.file_filter"), &["toml", "txt", "tsv"])
                .add_filter(tr("import.all_files"), &["*"])
                .pick_file()
            else {
                return;
            };
            self.merge_phrases(source);
        }
    }

    /// 把选好的短语文件并进现有的；同码同文本的不重复加。
    pub(super) fn merge_phrases(&mut self, source: PathBuf) {
        let result = std::fs::read_to_string(&source)
            .map_err(|error| tr_args("phrases.cant_read", &[("error", &error)]))
            .and_then(|text| import_phrases(&text))
            .and_then(|(imported, skipped)| {
                let total = imported.len();
                let (list, added) = merge_imported(&self.config.custom_phrases, imported);
                if added > 0 {
                    self.write_phrases(&list)?;
                }
                let mut summary = tr_args("phrases.added", &[("n", &added)]);
                if total > added {
                    summary.push_str(&tr_args("phrases.existing", &[("n", &(total - added))]));
                }
                if let Some(first) = skipped.first() {
                    summary.push_str(&tr_args(
                        "phrases.skipped",
                        &[("n", &skipped.len()), ("first", first)],
                    ));
                }
                Ok(summary)
            });
        self.notice = Some(("phrases-transfer", result.unwrap_or_else(|error| error)));
    }

    /// 全部短语（含关着的）存成一个文件，换电脑或备份时在另一边导入。
    pub(super) fn export_phrases(&mut self) {
        let phrases = &self.config.custom_phrases;
        if phrases.is_empty() {
            self.notice = Some((
                "phrases-transfer",
                tr("phrases.nothing_to_export").to_owned(),
            ));
            return;
        }
        let name = tr_args(
            "phrases.file_name",
            &[("date", &jiff::ZonedDateTime::now().date())],
        );
        let Some(target) = self
            .file_dialog()
            .set_title(tr("phrases.export_title"))
            .set_file_name(&name)
            .add_filter(tr("phrases.file_filter"), &["toml"])
            .save_file()
        else {
            return;
        };
        let notice = match std::fs::write(&target, export_phrases(phrases)) {
            Ok(()) => tr_args(
                "phrases.exported",
                &[("n", &phrases.len()), ("path", &target.display())],
            ),
            Err(error) => tr_args("phrases.cant_write", &[("error", &error)]),
        };
        self.notice = Some(("phrases-transfer", notice));
    }

    pub(super) fn write_phrases(&mut self, list: &[CustomPhrase]) -> Result<(), String> {
        Config::set_custom_phrases(&self.path, list)?;
        self.reload();
        Ok(())
    }
}
