use crate::handlers::{Context, Domain};
use aixkom_contracts::{BridgeReply, MethodSpec, MigrationStatus, load_methods};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    any::Any,
    collections::{HashMap, HashSet},
    io,
    path::Path,
};

macro_rules! declare_modules {
    ($($module:ident),* $(,)?) => {
        $(mod $module;)*
        pub(crate) const DESCRIPTORS: &[&Descriptor] = &[$(&$module::DESCRIPTOR),*];
    };
}

declare_modules! {
    liveclip,
}

pub(crate) type State = Box<dyn Any + Send + Sync>;
type Initializer = fn(&Path, Host) -> io::Result<State>;
type SelfCheck = fn(&Context<'_>) -> Value;

#[derive(Clone, Copy)]
pub(crate) enum Host {
    Runtime,
    Isolated,
}

#[derive(Clone, Copy)]
pub(crate) enum CapabilityQuery {
    Bootstrap,
    Dispatch,
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(crate) enum Capability {
    Available,
    Unavailable {
        reason_code: &'static str,
        message: &'static str,
    },
    Deferred {
        reason_code: &'static str,
        message: &'static str,
    },
}

pub(crate) struct Descriptor {
    pub(crate) module_id: &'static str,
    pub(crate) domains: &'static [(&'static str, Domain)],
    pub(crate) compat_methods: &'static [&'static str],
    pub(crate) methods_json: &'static str,
    pub(crate) initialize: Initializer,
    pub(crate) capability: fn(&dyn Any, &Path, CapabilityQuery) -> Capability,
    pub(crate) lifecycle: Option<fn(&dyn Any)>,
    pub(crate) self_check: Option<SelfCheck>,
    pub(crate) resources_json: Option<&'static str>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Resources {
    module_id: String,
    bundled_files: Vec<BundledFile>,
    #[serde(default)]
    legacy_runtime_layout: Vec<RuntimePath>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RuntimePath {
    path: String,
    platform: String,
    required: bool,
    source: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BundledFile {
    path: String,
    platform: String,
    required: bool,
    size: u64,
    sha256: String,
    source: String,
    license: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskId {
    id: String,
    source: String,
}

pub(crate) struct Assembly {
    pub(crate) methods: Vec<MethodSpec>,
    pub(crate) domains: Vec<Domain>,
    descriptors: Vec<&'static Descriptor>,
    owners: HashMap<String, &'static str>,
    compat_len: usize,
}

impl Assembly {
    pub(crate) fn production() -> io::Result<Self> {
        assemble(crate::DOMAINS, DESCRIPTORS)
    }

    pub(crate) fn initialize(&self, root: &Path, host: Host) -> io::Result<States> {
        let mut states = States {
            owners: self.owners.clone(),
            gated: self.methods[self.compat_len..]
                .iter()
                .filter(|method| method.status != MigrationStatus::NotMigrated)
                .map(|method| method.name.clone())
                .collect(),
            entries: Vec::with_capacity(self.descriptors.len()),
        };
        for descriptor in &self.descriptors {
            states
                .entries
                .push((descriptor, (descriptor.initialize)(root, host)?));
        }
        Ok(states)
    }
}

fn invalid_manifest(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn identifier(name: &str) -> bool {
    let mut chars = name.bytes();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_lowercase() || first == b'_')
        && chars.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

fn valid_module_id(id: &str) -> bool {
    id.split('-').all(|part| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    })
}

pub(crate) fn task_ids() -> io::Result<HashSet<String>> {
    let tasks: Vec<TaskId> =
        serde_json::from_str(include_str!("../../../migration/task_ids.json"))?;
    let mut ids = HashSet::new();
    for task in tasks {
        if task.id.trim().is_empty() || task.source.trim().is_empty() || !ids.insert(task.id) {
            return Err(invalid_manifest("无效或重复的模块任务编号。"));
        }
    }
    Ok(ids)
}

fn valid_resource_path(path: &str) -> bool {
    path.split('/').all(|component| {
        !component.is_empty()
            && !matches!(component, "." | "..")
            && !component.ends_with(['.', ' '])
            && !component
                .chars()
                .any(|ch| ch.is_control() || "\\:<>\"|?*".contains(ch))
    })
}

fn validate_resources(
    descriptor: &Descriptor,
    bundled_paths: &mut HashSet<String>,
) -> io::Result<()> {
    let Some(raw) = descriptor.resources_json else {
        return Ok(());
    };
    let manifest: Resources = serde_json::from_str(raw)?;
    if manifest.module_id != descriptor.module_id {
        return Err(invalid_manifest("模块资源清单 ID 不匹配。"));
    }
    let valid_platform = |platform: &str| matches!(platform, "windows" | "macos" | "linux" | "all");
    let mut local_paths = HashSet::new();
    for file in &manifest.bundled_files {
        if !valid_resource_path(&file.path)
            || !valid_platform(&file.platform)
            || file.sha256.len() != 64
            || !file.sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
            || file.source.trim().is_empty()
            || file.license.trim().is_empty()
            || (file.required && file.size == 0)
            || !local_paths.insert(file.path.to_lowercase())
            || !bundled_paths.insert(file.path.to_lowercase())
        {
            return Err(invalid_manifest(format!(
                "无效或重复的打包资源 {}",
                file.path
            )));
        }
    }
    for file in &manifest.legacy_runtime_layout {
        let path = if file.required {
            file.path.as_str()
        } else {
            file.path.trim_end_matches('/')
        };
        if !valid_resource_path(path)
            || !valid_platform(&file.platform)
            || file.source.trim().is_empty()
            || !local_paths.insert(path.to_lowercase())
        {
            return Err(invalid_manifest(format!(
                "无效或重复的兼容资源 {}",
                file.path
            )));
        }
    }
    Ok(())
}

fn claim_methods(
    descriptor: &Descriptor,
    compat: &[MethodSpec],
    fragment: &[MethodSpec],
    owners: &mut HashMap<String, &'static str>,
) -> io::Result<()> {
    let mut claims = HashMap::new();
    for &name in descriptor.compat_methods {
        let spec = compat
            .iter()
            .find(|spec| spec.name == name)
            .ok_or_else(|| invalid_manifest(format!("未知的兼容方法 {name}。")))?;
        if claims.insert(name, spec).is_some() {
            return Err(invalid_manifest(format!("重复声明兼容方法 {name}。")));
        }
    }
    claims.extend(fragment.iter().map(|spec| (spec.name.as_str(), spec)));
    let mut domains = HashSet::new();
    let mut handlers = HashSet::new();
    for &(domain_name, domain) in descriptor.domains {
        if !identifier(domain_name) || !domains.insert(domain_name) {
            return Err(invalid_manifest(format!(
                "无效或重复的模块 domain {domain_name}。"
            )));
        }
        for &(name, _) in domain {
            if !handlers.insert(name)
                || claims.get(name).is_none_or(|spec| {
                    spec.domain != domain_name || spec.status == MigrationStatus::NotMigrated
                })
            {
                return Err(invalid_manifest(format!(
                    "模块 handler 与方法声明不符 {name}。"
                )));
            }
        }
    }
    for (name, spec) in claims {
        if !domains.contains(spec.domain.as_str())
            || (spec.status != MigrationStatus::NotMigrated && !handlers.contains(name))
            || owners
                .insert(name.to_owned(), descriptor.module_id)
                .is_some()
        {
            return Err(invalid_manifest(format!(
                "模块方法缺少对应 handler 或归属冲突 {name}。"
            )));
        }
    }
    Ok(())
}

pub(crate) fn assemble(
    legacy_domains: &[Domain],
    descriptors: &[&'static Descriptor],
) -> io::Result<Assembly> {
    let mut methods = load_methods()?;
    let compat_len = methods.len();
    let mut names = HashSet::new();
    for method in &methods {
        if !names.insert(method.name.clone()) {
            return Err(invalid_manifest(format!(
                "重复的兼容方法 {}。",
                method.name
            )));
        }
    }
    let ids = task_ids()?;
    let mut descriptors = descriptors.to_vec();
    descriptors.sort_by_key(|descriptor| descriptor.module_id);
    let mut module_ids = HashSet::new();
    let mut bundled_paths = HashSet::new();
    let mut domains = legacy_domains.to_vec();
    let mut owners = HashMap::new();
    for descriptor in &descriptors {
        if !valid_module_id(descriptor.module_id) || !module_ids.insert(descriptor.module_id) {
            return Err(invalid_manifest(format!(
                "无效或重复的模块 ID {}。",
                descriptor.module_id
            )));
        }
        validate_resources(descriptor, &mut bundled_paths)?;
        let fragment: Vec<MethodSpec> = serde_json::from_str(descriptor.methods_json)?;
        for method in &fragment {
            let mut params = HashSet::new();
            if !identifier(&method.name)
                || !identifier(&method.domain)
                || !ids.contains(&method.owner_task)
                || method.required_args > method.params.len()
                || method
                    .params
                    .iter()
                    .any(|param| !identifier(param) || !params.insert(param))
                || (!method.blocked_on.is_empty() && method.status != MigrationStatus::Transitional)
                || !names.insert(method.name.clone())
            {
                return Err(invalid_manifest(format!(
                    "无效或重复的模块方法 {}。",
                    method.name
                )));
            }
        }
        claim_methods(descriptor, &methods[..compat_len], &fragment, &mut owners)?;
        domains.extend(descriptor.domains.iter().map(|&(_, domain)| domain));
        methods.extend(fragment);
    }

    Ok(Assembly {
        methods,
        domains,
        descriptors,
        owners,
        compat_len,
    })
}

pub(crate) struct States {
    entries: Vec<(&'static Descriptor, State)>,
    owners: HashMap<String, &'static str>,
    gated: HashSet<String>,
}

impl States {
    pub(crate) fn get<T: Any>(&self, id: &str) -> Option<&T> {
        self.entries
            .iter()
            .find(|(descriptor, _)| descriptor.module_id == id)?
            .1
            .downcast_ref()
    }

    /// Test-only: swap one module's state and keep its descriptor. True when `id` exists.
    #[cfg(test)]
    pub(crate) fn replace<T: Any + Send + Sync>(&mut self, id: &str, value: T) -> bool {
        self.entries
            .iter_mut()
            .find(|(descriptor, _)| descriptor.module_id == id)
            .map(|entry| entry.1 = Box::new(value))
            .is_some()
    }

    pub(crate) fn owner(&self, method: &str) -> Option<&'static str> {
        self.owners.get(method).copied()
    }

    pub(crate) fn capabilities(&self, root: &Path) -> Map<String, Value> {
        self.entries
            .iter()
            .map(|(descriptor, state)| {
                let capability =
                    (descriptor.capability)(state.as_ref(), root, CapabilityQuery::Bootstrap);
                (descriptor.module_id.to_owned(), json!(capability))
            })
            .collect()
    }

    pub(crate) fn denial(&self, method: &str, root: &Path) -> Option<BridgeReply> {
        if !self.gated.contains(method) {
            return None;
        }
        let owner = self.owner(method)?;
        let (descriptor, state) = self
            .entries
            .iter()
            .find(|(descriptor, _)| descriptor.module_id == owner)?;
        let capability = (descriptor.capability)(state.as_ref(), root, CapabilityQuery::Dispatch);
        match capability {
            Capability::Available => None,
            Capability::Unavailable {
                reason_code,
                message,
            }
            | Capability::Deferred {
                reason_code,
                message,
            } => Some(crate::handlers::invalid(&format!(
                "{message} [{reason_code}]"
            ))),
        }
    }

    pub(crate) fn self_checks(&self, context: &Context<'_>) -> Map<String, Value> {
        self.entries
            .iter()
            .filter_map(|(descriptor, _)| {
                let check = descriptor.self_check?;
                Some((descriptor.module_id.to_owned(), check(context)))
            })
            .collect()
    }
}

impl Drop for States {
    fn drop(&mut self) {
        while let Some((descriptor, state)) = self.entries.pop() {
            if let Some(release) = descriptor.lifecycle {
                release(state.as_ref());
            }
        }
    }
}
