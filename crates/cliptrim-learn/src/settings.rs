//! `AppSettingsStore` の上に自動化レベル設定の口を載せる（C# `AppSettingsAutomationLevels`）。
//!
//! `LearningSuggestionService` はこの trait だけを見る。テストでは固定値の実装を渡せる。

use cliptrim_core::learning::AutomationLevel;
use cliptrim_storage::settings::AppSettingsStore;

use crate::convert;
use crate::suggestion::{AutomationLevelSettings, AutomationLevelSettingsSource};

/// `AppSettingsStore` から自動化レベルの上限・しきい値を読む（書き換えの口も持つ）。
pub struct AppSettingsAutomationLevels {
    store: AppSettingsStore,
}

impl AppSettingsAutomationLevels {
    pub fn new(store: AppSettingsStore) -> Self {
        Self { store }
    }

    /// 上限レベルを保存する（C# `Cap` setter + `SaveAsync`）。
    pub fn set_cap(&self, cap: AutomationLevel) {
        self.store.set_automation_level_cap(cap as i32);
        self.store.save();
    }

    /// しきい値を保存する。`None` で既定に戻す。
    pub fn set_thresholds(
        &self,
        thresholds: Option<cliptrim_core::learning::AutomationThresholds>,
    ) {
        self.store
            .set_automation_thresholds(thresholds.map(convert::to_storage_thresholds).as_ref());
        self.store.save();
    }

    /// 上限レベル（int の生値。`automation_level_cap` 相当）。
    pub fn cap_raw(&self) -> i32 {
        self.store.automation_level_cap()
    }
}

impl AutomationLevelSettingsSource for AppSettingsAutomationLevels {
    fn current(&self) -> AutomationLevelSettings {
        AutomationLevelSettings {
            cap: match self.store.automation_level_cap() {
                1 => AutomationLevel::Suggest,
                2 => AutomationLevel::Draft,
                3 => AutomationLevel::Queue,
                _ => AutomationLevel::Collecting,
            },
            thresholds: convert::to_core_thresholds(self.store.automation_thresholds()),
        }
    }
}

/// 試験・CLI 用の固定値の設定（C# のテストダブル相当）。
pub struct FixedAutomationLevels(pub AutomationLevelSettings);

impl AutomationLevelSettingsSource for FixedAutomationLevels {
    fn current(&self) -> AutomationLevelSettings {
        self.0.clone()
    }
}
