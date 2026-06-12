use std::collections::HashMap;
use std::sync::Mutex;

/// 查询向量 LRU（§7.4：容量 256，键=「模型|维度|查询文本」——模型防跨模型串缓存，
/// 维度防同模型改维后旧向量 KNN 失配，M5-3 评审实证）。
pub struct QueryCache {
    inner: Mutex<Inner>,
    cap: usize,
}
struct Inner {
    map: HashMap<String, Vec<f32>>,
    order: std::collections::VecDeque<String>,
}

impl QueryCache {
    pub fn new(cap: usize) -> Self {
        Self {
            inner: Mutex::new(Inner { map: HashMap::new(), order: Default::default() }),
            cap,
        }
    }

    pub fn get(&self, key: &str) -> Option<Vec<f32>> {
        let mut g = self.inner.lock().unwrap();
        if let Some(v) = g.map.get(key).cloned() {
            // 触达提鲜
            g.order.retain(|k| k != key);
            g.order.push_back(key.to_string());
            return Some(v);
        }
        None
    }

    pub fn put(&self, key: String, v: Vec<f32>) {
        let mut g = self.inner.lock().unwrap();
        if g.map.insert(key.clone(), v).is_none() {
            g.order.push_back(key);
        } else {
            let k2 = key;
            g.order.retain(|k| k != &k2);
            g.order.push_back(k2);
        }
        while g.map.len() > self.cap {
            if let Some(old) = g.order.pop_front() {
                g.map.remove(&old);
            } else {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lru_evicts_oldest_and_refreshes_on_get() {
        let c = QueryCache::new(2);
        c.put("a".into(), vec![1.0]);
        c.put("b".into(), vec![2.0]);
        assert!(c.get("a").is_some()); // a 提鲜 → b 变最旧
        c.put("c".into(), vec![3.0]); // 逐出 b
        assert!(c.get("b").is_none());
        assert!(c.get("a").is_some());
        assert!(c.get("c").is_some());
    }
}
