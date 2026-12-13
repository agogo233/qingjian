//! 文件扫描、配置解析、词库和方案读取都在后台完成。

use std::path::PathBuf;

use qingjian_core::{
    Language, Learner, NoTranslator, PanelHistory, Translator, UsageMeter, VocabularyTracker,
};
use qingjian_dictionary::Dictionary;
use qingjian_learning::{PanelUsage, UsageStats, VocabularyBook};
use qingjian_platform::{Config, LocalModelConfig, PreparedScheme, SchemeSlot};
use qingjian_predict::API_USAGE_FILE;

use super::{ConfigReload, mtime};
use crate::assembly::{self, CloudServices};

pub(super) struct PreparedReload {
    /// 与本批资源对应的配置和文件指纹。
    pub(super) state: ConfigReload,
    /// 成功解析的新配置；解析失败时保留正在使用的配置。
    pub(super) config: Option<Config>,
    /// 已经读好的双拼布局和形码码表。
    pub(super) schemes: Option<PreparedScheme>,
    /// 已读好的附加词库；空数组表示清除。
    pub(super) dictionaries: Option<Vec<Dictionary>>,
    /// 下载的英文释义表变化后的替换器。
    pub(super) english: Option<Box<dyn Translator>>,
    /// 学习语言或释义表变化后的替换器。
    pub(super) translator: Option<Box<dyn Translator>>,
    /// 需要启动、重载或卸载的本地模型配置及当前解析到的模型路径。
    pub(super) model: Option<(LocalModelConfig, Option<PathBuf>)>,
    /// 已初始化的云服务，包括从磁盘读取的用量记录。
    pub(super) cloud: Option<CloudServices>,
    /// 学习数据被外部改了（设置程序导入）：后台读好的各表，输入线程直接换上。
    pub(super) learning_tables: Option<LearningTables>,
}

/// 学习数据各表的后台重读结果；未落盘的内存增量（最多一个落盘间隔）让它丢掉，文件才是准的。
pub(super) struct LearningTables {
    pub(super) learner: Box<dyn Learner>,
    pub(super) usage: Box<dyn UsageMeter>,
    pub(super) panel: Box<dyn PanelHistory>,
    pub(super) vocabulary: Box<dyn VocabularyTracker>,
}

impl PreparedReload {
    pub(super) fn load(mut state: ConfigReload, slot: SchemeSlot, code_loaded: bool) -> Self {
        let current = mtime(&state.config_path);
        let config = if current != state.last_mtime {
            match Config::load(&state.config_path) {
                Ok(config) => Some(config),
                Err(error) => {
                    tracing::error!(%error, "failed to reload configuration, keeping previous configuration");
                    None
                }
            }
        } else {
            None
        };
        state.last_mtime = current;
        if let Some(config) = &config {
            state.applied_config = config.clone();
        }
        let files = state.dict_snapshot();
        let dictionaries = if files != state.dictionary_files
            || state.applied_config.dictionaries != state.applied_dictionaries
        {
            state.dictionary_files = files;
            state.applied_dictionaries = state.applied_config.dictionaries.clone();
            Some(state.load_dictionaries())
        } else {
            None
        };
        let files = state.glossary_snapshot();
        let glossaries_changed = files != state.glossary_files;
        state.glossary_files = files;
        let learning_files = state.learning_snapshot();
        let learning = learning_files != state.learning_files;
        state.learning_files = learning_files;
        let learning_tables = learning.then(|| {
            let records = state.user.records();
            LearningTables {
                learner: Box::new(assembly::load_learner(&state.user.learning())),
                usage: Box::new(UsageStats::open(&records)),
                panel: Box::new(PanelUsage::open(&records)),
                vocabulary: Box::new(VocabularyBook::open(records.join("user-vocab.tsv"))),
            }
        });
        let english = glossaries_changed.then(|| {
            assembly::glossary_file(
                &state.root,
                Some(&state.user.downloads()),
                Language::Chinese,
            )
            .and_then(|path| assembly::load_english_glossary(&path))
            .map_or_else(
                || Box::new(NoTranslator) as Box<dyn Translator>,
                |glossary| Box::new(glossary),
            )
        });
        let language = assembly::learning_language(&state.applied_config);
        // 学习数据被外部改了（设置程序导入）时个人释义表（`learning/` 下）也可能变了，一并按当前学习语言重换
        let translator = if glossaries_changed || language != state.applied_language || learning {
            Self::load_translator(language, &state)
        } else {
            None
        };
        if translator.is_some() {
            state.applied_language = language;
        }
        let files = state.scheme_snapshot();
        let schemes = if config.is_some() || files != state.scheme_files {
            state.scheme_files = files;
            Some(slot.prepare(
                &state.applied_config,
                Some(&state.user.custom()),
                Some(&state.root.join("data/generated/schemes")),
                code_loaded,
            ))
        } else {
            None
        };
        let (model_path, model_files) = state.model_snapshot();
        let model_changed = state.applied_config.model != state.applied_model
            || (state.applied_config.model.enabled && model_files != state.model_files);
        state.model_files = model_files;
        let model = model_changed.then(|| (state.applied_config.model.clone(), model_path));
        if let Some((model, _)) = &model {
            state.applied_model = model.clone();
        }
        let cloud = if state.applied_config.predict != state.applied_predict {
            state.applied_predict = state.applied_config.predict.clone();
            Some(CloudServices::load(
                &state.applied_predict,
                Some(state.user.records().join(API_USAGE_FILE)),
            ))
        } else {
            None
        };
        Self {
            state,
            config,
            schemes,
            dictionaries,
            english,
            translator,
            model,
            cloud,
            learning_tables,
        }
    }

    fn load_translator(
        language: Option<Language>,
        state: &ConfigReload,
    ) -> Option<Box<dyn Translator>> {
        let Some(language) = language else {
            return Some(Box::new(NoTranslator));
        };
        let Some(path) =
            assembly::glossary_file(&state.root, Some(&state.user.downloads()), language)
        else {
            tracing::warn!(
                language = language.code(),
                "glossary unavailable, keeping previous learning language"
            );
            return None;
        };
        match assembly::load_glossary(language, &path, Some(&state.user.learning())) {
            Ok(glossary) => Some(Box::new(glossary)),
            Err(error) => {
                tracing::warn!(%error, "failed to load glossary, keeping previous learning language");
                None
            }
        }
    }
}
