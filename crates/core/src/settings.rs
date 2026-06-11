use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const DEFAULT_MCP_PORT: u16 = 27121;

/// 应用配置（FR-601 骨架版，M2 扩展任务模型映射等字段）。
/// 红线：本文件永不出现明文密钥——密钥只存 keyring，这里只存引用名（FR-603）。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub offline: bool,
    pub mcp_enabled: bool,
    pub mcp_port: u16,
    pub providers: Vec<ProviderConfig>,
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
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            offline: false,
            mcp_enabled: true,
            mcp_port: DEFAULT_MCP_PORT,
            providers: vec![],
        }
    }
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

}
