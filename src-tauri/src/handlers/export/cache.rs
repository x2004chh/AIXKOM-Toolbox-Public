use super::*;
use std::collections::VecDeque;

// Root-scoped entries keep isolated shells and tests from sharing cached replies.
#[derive(Default)]
pub(crate) struct Cache(VecDeque<(PathBuf, String, Value)>);

impl Cache {
    #[cfg(test)]
    pub(crate) fn keys(&self, root: &Path) -> Vec<String> {
        self.0
            .iter()
            .filter(|(r, _, _)| r == root)
            .map(|(_, k, _)| k.clone())
            .collect()
    }
    pub(crate) fn get(&self, root: &Path, key: &str) -> Option<Value> {
        self.0
            .iter()
            .find(|(r, k, _)| r == root && k == key)
            .map(|(_, _, v)| v.clone())
    }
    pub(crate) fn clear(&mut self, root: &Path) {
        self.0.retain(|(r, _, _)| r != root);
    }
    pub(crate) fn insert(&mut self, root: &Path, key: String, value: Value, preview: bool) {
        let count = self.0.iter().filter(|(r, _, _)| r == root).count();
        if preview && count > 6 {
            self.clear(root);
        } else if !preview && count >= 8 {
            let first = self.0.iter().position(|(r, _, _)| r == root).unwrap();
            self.0.remove(first);
        }
        if let Some((_, _, cached)) = self.0.iter_mut().find(|(r, k, _)| r == root && k == &key) {
            *cached = value;
        } else {
            self.0.push_back((root.to_owned(), key, value));
        }
    }
}

pub(crate) fn key(mut value: Value) -> String {
    value.sort_all_objects();
    value.to_string()
}

pub(crate) fn stamp(path: &Path) -> Result<Value, BridgeReply> {
    match path.metadata() {
        Ok(m) => Ok(json!([m.len(), m.last_write_time()])),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Value::Null),
        Err(e) => Err(io_error(e)),
    }
}
