use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

pub const DEFAULT_MCP_PORT: u16 = 27121;

/// DashScope embedding 模型名（FR-601/602）。
pub const DASHSCOPE_EMBED_MODEL: &str = "text-embedding-v4";

/// 任务→模型绑定（FR-602）。provider 为 ProviderConfig.name 引用。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ModelBinding {
    pub provider: String,
    pub model: String,
}

/// 四类任务的独立模型映射（embedding 与生成端点分离明示——FR-602）。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct TaskModels {
    pub qa: Option<ModelBinding>,
    pub summary: Option<ModelBinding>,
    pub tagging: Option<ModelBinding>,
    pub embed: Option<ModelBinding>,
}

/// 模型单价（人民币元 / 百万 token）。出厂值仅为参考，settings.json 可改（§11.4）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Price {
    pub prompt_per_1m: f64,
    pub completion_per_1m: f64,
}

fn default_dream_cost_cap() -> f64 { 5.0 }

fn default_price_table() -> BTreeMap<String, Price> {
    // 行情随时变——此表是出厂参考价，用户可直接改 settings.json（UI 编辑 P1）
    let mut t = BTreeMap::new();
    t.insert("qwen-plus".into(), Price { prompt_per_1m: 0.8, completion_per_1m: 2.0 });
    t.insert("qwen-turbo".into(), Price { prompt_per_1m: 0.3, completion_per_1m: 0.6 });
    t.insert("qwen-max".into(), Price { prompt_per_1m: 2.4, completion_per_1m: 9.6 });
    t.insert("text-embedding-v4".into(), Price { prompt_per_1m: 0.5, completion_per_1m: 0.0 });
    t.insert("deepseek-chat".into(), Price { prompt_per_1m: 2.0, completion_per_1m: 3.0 });
    t.insert("deepseek-reasoner".into(), Price { prompt_per_1m: 4.0, completion_per_1m: 16.0 });
    t
}

/// 应用配置（FR-601 骨架版，M2 扩展任务模型映射等字段）。
/// 红线：本文件永不出现明文密钥——密钥只存 keyring，这里只存引用名（FR-603）。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub offline: bool,
    pub mcp_enabled: bool,
    pub mcp_port: u16,
    pub providers: Vec<ProviderConfig>,
    pub task_models: TaskModels,
    /// 向量维度（变更需重建索引——A9；与 meta.embedding_dim 在 ensure_ready 时对账）。
    /// 合法域 64..=4096 由命令层校验；直接改配置文件可旁路（桌面单用户接受）。
    pub embedding_dim: u32,
    /// 模型单价表（人民币元/百万 token）。出厂值仅供参考，用户可改 settings.json（§11.4）。
    #[serde(default = "default_price_table")]
    pub price_table: BTreeMap<String, Price>,
    /// Auto-dream 单次 run 费用上限（¥，套 price_table 估算口径，非账单）。默认宽松。
    #[serde(default = "default_dream_cost_cap")]
    pub dream_cost_cap: f64,
    /// 自动打标调度：true=每日自动「立即整理」。默认 false（关）。
    pub dream_auto_tag: bool,
    /// 自动周期回顾调度：Some(Week)=每周 / Some(Month)=每月；None=关。默认 None。
    pub dream_auto_summary: Option<crate::dream::summary::Period>,
}

/// 前向兼容契约（M2+）：本结构**没有** `#[serde(default)]`——给它新增字段时
/// 必须用 `Option<T>` 或字段级 `#[serde(default)]`，否则旧配置文件会整体解析失败
/// （Settings 级的 default 只在 providers 键缺失时生效，救不了条目内缺字段）。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ProviderConfig {
    pub name: String,
    pub base_url: String,
    pub model: String,
    /// keyring 条目名（如 "provider/dashscope"）
    pub api_key_ref: String,
    /// 该 provider 无 embedding 能力（如 DeepSeek）——UI 绑定 embed 时警示
    #[serde(default)]
    pub no_embedding: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            offline: false,
            mcp_enabled: true,
            mcp_port: DEFAULT_MCP_PORT,
            providers: vec![],
            task_models: TaskModels::default(),
            embedding_dim: 1024,
            price_table: default_price_table(),
            dream_cost_cap: default_dream_cost_cap(),
            dream_auto_tag: false,
            dream_auto_summary: None,
        }
    }
}

/// DashScope OpenAI 兼容模式预设（FR-601）。
/// model = 对话默认；embedding 模型由 TaskModels.embed.model 指定（= DASHSCOPE_EMBED_MODEL）。
/// api_key_ref 必须等于 "provider/{name}"——M2-9 save_provider 按此约定生成（测试已锁）。
pub fn dashscope_preset() -> ProviderConfig {
    ProviderConfig {
        name: "dashscope".into(),
        base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1".into(),
        model: "qwen-plus".into(),
        api_key_ref: "provider/dashscope".into(),
        no_embedding: false,
    }
}

/// DeepSeek 预设——官方 API 无 embedding 接口（UI 据 no_embedding 警示）。
pub fn deepseek_preset() -> ProviderConfig {
    ProviderConfig {
        name: "deepseek".into(),
        base_url: "https://api.deepseek.com/v1".into(),
        model: "deepseek-chat".into(),
        api_key_ref: "provider/deepseek".into(),
        no_embedding: true,
    }
}

/// MCP Bearer token：32 字节 CSPRNG → 64 位十六进制（等熵于 base64url 口径，免引依赖）。
pub fn generate_token() -> String {
    let mut buf = [0u8; 32];
    getrandom::fill(&mut buf).expect("系统 CSPRNG 不可用");
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

impl Settings {
    /// 文件缺失 → 默认值；文件损坏 → Err（绝不静默重置用户配置）。
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("读取配置文件失败: {}", path.display()))?;
        serde_json::from_str(&text)
            .with_context(|| format!("解析配置文件失败: {}", path.display()))
    }

    /// 原子保存：写临时文件后替换。
    /// Windows 上 rename 不覆盖已存在目标，所以先删再改名。
    /// 残余风险：若进程恰在删除后、rename 前崩溃，目标文件不存在，
    /// 下次启动 load 会静默返回默认值（用户配置丢失）。单进程桌面应用中
    /// 该窗口为微秒级、概率极低，权衡后可接受；换取的是绝不读到半写文件。
    pub fn save(&self, path: &Path) -> Result<()> {
        // with_extension 替换的是最后一段扩展名："settings.json" -> "settings.json.tmp"。
        // 该语义依赖路径以 .json 结尾（DataDir::settings_path 固定保证）。
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self)?)
            .with_context(|| format!("写入临时配置文件失败: {}", tmp.display()))?;
        if path.exists() {
            std::fs::remove_file(path)
                .with_context(|| format!("删除旧配置文件失败: {}", path.display()))?;
        }
        std::fs::rename(&tmp, path)
            .with_context(|| format!("替换配置文件失败: {} -> {}", tmp.display(), path.display()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generate_token_is_64_hex_and_unique() {
        let a = super::generate_token();
        let b = super::generate_token();
        assert_eq!(a.len(), 64);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn load_missing_file_returns_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let s = Settings::load(&dir.path().join("settings.json")).unwrap();
        assert_eq!(s, Settings::default());
        assert_eq!(s.mcp_port, DEFAULT_MCP_PORT);
    }

    #[test]
    fn save_load_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut s = Settings {
            offline: true,
            ..Settings::default()
        };
        s.providers.push(ProviderConfig {
            name: "dashscope".into(),
            base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1".into(),
            model: "qwen-plus".into(),
            api_key_ref: "provider/dashscope".into(),
            no_embedding: false,
        });
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path).unwrap(), s);
        // 落盘内容应为人类可读的 pretty JSON（防止误改为 to_string）
        let content = std::fs::read_to_string(&path).unwrap();
        assert!(content.contains('\n'), "保存的 JSON 应为缩进格式");
        // 保存两次（覆盖路径）也成功
        s.save(&path).unwrap();
    }

    #[test]
    fn unknown_fields_are_tolerated() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, r#"{ "offline": true, "future_field": 42 }"#).unwrap();
        let s = Settings::load(&path).unwrap();
        assert!(s.offline);
    }

    #[test]
    fn corrupt_file_is_an_error_not_silent_reset() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, "{ not json").unwrap();
        assert!(Settings::load(&path).is_err());
    }

    #[test]
    fn m1_settings_file_loads_with_m2_defaults() {
        // M1 期落盘的旧文件（无 M2 字段）必须可加载且取默认值（前向兼容契约）
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(
            &path,
            r#"{ "offline": false, "mcp_enabled": true, "mcp_port": 27121,
                 "providers": [{ "name": "x", "base_url": "http://b", "model": "m",
                                  "api_key_ref": "provider/x" }] }"#,
        )
        .unwrap();
        let s = Settings::load(&path).unwrap();
        assert_eq!(s.embedding_dim, 1024);
        assert!(s.task_models.embed.is_none());
        assert!(!s.providers[0].no_embedding, "旧 provider 条目缺字段应默认 false");
    }

    #[test]
    fn presets_have_expected_shape() {
        let d = dashscope_preset();
        assert_eq!(d.name, "dashscope");
        assert!(d.base_url.contains("compatible-mode/v1"));
        assert!(!d.no_embedding);
        let k = deepseek_preset();
        assert_eq!(k.name, "deepseek");
        assert!(k.no_embedding, "DeepSeek 无 embedding 接口（PRD FR-602 风险项）");
        assert_eq!(DASHSCOPE_EMBED_MODEL, "text-embedding-v4");
        // 锁定 keyring 命名契约：api_key_ref == "provider/{name}"（M2-9 依赖）
        assert_eq!(d.api_key_ref, "provider/dashscope");
        assert_eq!(k.api_key_ref, "provider/deepseek");
    }

    #[test]
    fn price_table_has_factory_defaults_and_roundtrips() {
        let s = Settings::default();
        assert!(s.price_table.contains_key("text-embedding-v4"), "出厂表应含常用模型");
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.json");
        s.save(&p).unwrap();
        let loaded = Settings::load(&p).unwrap();
        assert_eq!(loaded.price_table, s.price_table);
        // 旧配置无该字段 → default 回填（前向兼容契约）
        std::fs::write(&p, r#"{ "offline": false }"#).unwrap();
        let migrated = Settings::load(&p).unwrap();
        assert!(!migrated.price_table.is_empty());
    }

    #[test]
    fn task_models_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut s = Settings::default();
        s.task_models.embed = Some(ModelBinding {
            provider: "dashscope".into(),
            model: DASHSCOPE_EMBED_MODEL.into(),
        });
        s.embedding_dim = 512;
        s.save(&path).unwrap();
        let loaded = Settings::load(&path).unwrap();
        assert_eq!(loaded.task_models.embed.as_ref().unwrap().model, DASHSCOPE_EMBED_MODEL);
        assert_eq!(loaded.embedding_dim, 512);
    }

    #[test]
    fn dream_schedule_defaults_off_and_backfills() {
        assert!(!Settings::default().dream_auto_tag);
        assert_eq!(Settings::default().dream_auto_summary, None);
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.json");
        std::fs::write(&p, r#"{ "offline": false }"#).unwrap();
        let s = Settings::load(&p).unwrap();
        assert!(!s.dream_auto_tag);
        assert_eq!(s.dream_auto_summary, None);
    }

    #[test]
    fn dream_cost_cap_defaults_and_backfills() {
        assert_eq!(Settings::default().dream_cost_cap, 5.0);
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.json");
        // 旧文件无该字段 → 回填 5.0（字段级 serde default）
        std::fs::write(&p, r#"{ "offline": false }"#).unwrap();
        assert_eq!(Settings::load(&p).unwrap().dream_cost_cap, 5.0);
    }

}
