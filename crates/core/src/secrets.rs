use anyhow::Result;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// 密钥存取抽象（FR-603）：生产走系统凭据库，测试走内存。
pub trait SecretStore: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<String>>;
    fn set(&self, key: &str, value: &str) -> Result<()>;
    fn delete(&self, key: &str) -> Result<()>;
}

/// 初始化全局 Windows 凭据库为 keyring-core 默认 store（幂等）。
///
/// keyring-core 的默认 store 是进程级全局：所有 KeyringStore 实例共享同一
/// 底层凭据库，`service` 字段只是其中的命名空间——这是预期行为，勿把
/// OnceLock「修」成每实例初始化。初始化失败会被缓存至进程结束；若系统
/// 条件事后恢复，需重启应用（当前 Store::new 实际不可失败，此为防御约定）。
fn ensure_windows_store() -> Result<()> {
    static INIT: OnceLock<Result<(), String>> = OnceLock::new();
    INIT.get_or_init(|| {
        use windows_native_keyring_store::Store;
        keyring_core::set_default_store(
            Store::new().map_err(|e| e.to_string())?,
        );
        Ok(())
    })
    .as_ref()
    .map(|_| ())
    .map_err(|e| anyhow::anyhow!("failed to initialise Windows credential store: {e}"))
}

/// Windows 凭据管理器实现。service 固定为应用名，key 为条目名。
pub struct KeyringStore {
    service: String,
}

impl KeyringStore {
    pub fn new(service: &str) -> Self {
        Self { service: service.to_string() }
    }

    fn entry(&self, key: &str) -> Result<keyring_core::Entry> {
        ensure_windows_store()?;
        Ok(keyring_core::Entry::new(&self.service, key)?)
    }
}

impl SecretStore for KeyringStore {
    fn get(&self, key: &str) -> Result<Option<String>> {
        match self.entry(key)?.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring_core::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn set(&self, key: &str, value: &str) -> Result<()> {
        self.entry(key)?.set_password(value)?;
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<()> {
        match self.entry(key)?.delete_credential() {
            Ok(()) => Ok(()),
            Err(keyring_core::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}

/// 测试用内存实现。
#[derive(Default)]
pub struct MemorySecretStore(Mutex<HashMap<String, String>>);

impl SecretStore for MemorySecretStore {
    fn get(&self, key: &str) -> Result<Option<String>> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }

    fn set(&self, key: &str, value: &str) -> Result<()> {
        self.0.lock().unwrap().insert(key.into(), value.into());
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<()> {
        self.0.lock().unwrap().remove(key);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_store_roundtrip() {
        let s = MemorySecretStore::default();
        assert_eq!(s.get("k").unwrap(), None);
        s.set("k", "v").unwrap();
        assert_eq!(s.get("k").unwrap(), Some("v".into()));
        s.delete("k").unwrap();
        assert_eq!(s.get("k").unwrap(), None);
    }

    /// 真实凭据库冒烟：写-读-删，使用独立 service 名避免污染。
    #[test]
    fn keyring_store_smoke() {
        let s = KeyringStore::new("mem1-test");
        let key = format!(
            "smoke-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        s.set(&key, "secret").unwrap();
        assert_eq!(s.get(&key).unwrap(), Some("secret".into()));
        s.delete(&key).unwrap();
        assert_eq!(s.get(&key).unwrap(), None);
        s.delete(&key).unwrap(); // 删除不存在的条目也应 Ok
    }
}
