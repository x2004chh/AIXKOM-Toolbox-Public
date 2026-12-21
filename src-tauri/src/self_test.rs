use super::*;
use std::path::Path;

pub(super) fn contract_ok(state: &ShellState) -> Result<bool, serde_json::Error> {
    let context = handlers::Context {
        state,
        window: None,
    };
    let contract_ok = !state.methods.is_empty()
        && state.methods.iter().all(|method| {
            if method.required_args > method.params.len()
                || (!method.blocked_on.is_empty() && method.status != MigrationStatus::Transitional)
            {
                return false;
            }
            let request = BridgeRequest {
                method: method.name.clone(),
                args: if method.status == MigrationStatus::NotMigrated {
                    vec![]
                } else {
                    vec![Value::Null; method.params.len() + 1]
                },
                request_id: "r02-self-test".into(),
            };
            let Ok(wire) = serde_json::to_value(state.registry.dispatch(&context, &request)) else {
                return false;
            };
            match method.status {
                MigrationStatus::NotMigrated => wire["code"] == "not_migrated",
                MigrationStatus::Migrated | MigrationStatus::Transitional => {
                    wire["code"] == "invalid_args"
                        && wire["error"]
                            == if method.name == "bootstrap" {
                                "启动参数无效。"
                            } else {
                                "桥接方法的参数数量无效。"
                            }
                }
            }
        })
        && serde_json::to_value(BridgeReply::success(Value::Null))?
            == json!({"ok": true, "data": null})
        && state
            .events
            .snapshot(None)
            .is_ok_and(|snapshot| snapshot.cursor == 0 && snapshot.events.is_empty());
    Ok(contract_ok)
}

fn local_guard(known: io::Result<PathBuf>, local: Option<PathBuf>) -> io::Result<DataRootGuard> {
    let known =
        known.or_else(|_| {
            local.clone().ok_or_else(|| io::Error::other(
        "LocalAppData unavailable: Known Folder lookup failed and LOCALAPPDATA is missing"))
        })?;
    let local = local.unwrap_or_else(|| known.clone());
    if !known.is_absolute() || !local.is_absolute() {
        return Err(io::Error::other(
            "LocalAppData must be an absolute Windows path",
        ));
    }
    DataRootGuard::new(&local, &known)
}

pub(super) fn run(isolated_root: &Path) -> Result<Value, Box<dyn Error>> {
    let guard = local_guard(
        known_local_app_data(),
        env::var_os("LOCALAPPDATA").map(PathBuf::from),
    )?;
    // Guard rejects production paths before any filesystem access to them.
    let blocked = guard.checks_production();
    let root = guard.resolve(Some(isolated_root))?;
    let empty = !root.exists();
    let assembly = modules::Assembly::production()?;
    let registry = handlers::Registry::new(&assembly, &root, modules::Host::Isolated)?;
    let methods = assembly.methods;
    let state = ShellState {
        registry,
        assets: handlers::AssetContext::new(root.join("r5-assets"), guard)?,
        events: handlers::TaskEvents::default(),
        info: AppInfo::from_methods(root, &methods),
        methods,
        shutdown: Mutex::new(ShutdownCoordinator::new(SHUTDOWN_TIMEOUT)),
    };
    handlers::settings::initialize(&state.info.data_root);
    let context = handlers::Context {
        state: &state,
        window: None,
    };
    let bootstrap = serde_json::to_value(state.registry.dispatch(
        &context,
        &BridgeRequest {
            method: "bootstrap".into(),
            args: vec![],
            request_id: "r14".into(),
        },
    ))?;
    let features = &bootstrap["data"]["bridge_features"];
    let methods_match = state.methods.iter().all(|method| {
        features[&method.name] == json!(method.status != MigrationStatus::NotMigrated)
    }) && features
        .as_object()
        .is_some_and(|map| map.len() == state.methods.len());
    let not_migrated = state
        .methods
        .iter()
        .filter(|m| m.status == MigrationStatus::NotMigrated)
        .all(|m| {
            serde_json::to_value(state.registry.dispatch(
                &context,
                &BridgeRequest {
                    method: m.name.clone(),
                    args: vec![],
                    request_id: "r14".into(),
                },
            ))
            .is_ok_and(|reply| reply["code"] == "not_migrated")
        });
    let method_checks: Vec<Value> = state
        .methods
        .iter()
        .map(|m| {
            let spec = serde_json::to_value(m)?;
            let reply = serde_json::to_value(state.registry.dispatch(
                &context,
                &BridgeRequest {
                    method: m.name.clone(),
                    args: if m.status == MigrationStatus::NotMigrated {
                        vec![]
                    } else {
                        vec![Value::Null; m.params.len() + 1]
                    },
                    request_id: "r14".into(),
                },
            ))
            .unwrap_or(Value::Null);
            Ok(json!({"method": m.name, "required_args": m.required_args,
            "blocked_on": m.blocked_on,
            "reply": {"ok": reply["ok"], "code": reply["code"]},
            "passed": aixkom_self_test::dispatch_matches(&reply, &spec)}))
        })
        .collect::<Result<_, serde_json::Error>>()?;
    let transitional = method_checks.iter().all(|check| check["passed"] == true);
    let contract_ok = contract_ok(&state)?;
    let now = Instant::now();
    let mut shutdown = ShutdownCoordinator::new(Duration::from_millis(1));
    let token = shutdown
        .register("r14".into())
        .ok_or("task registration failed")?;
    let confirmation = shutdown.request_close(now);
    let stopping = shutdown.confirm(1, true, now);
    let cancelled = token.load(std::sync::atomic::Ordering::Acquire);
    let timeout = shutdown.status(now + Duration::from_secs(1));
    shutdown.finish("r14");
    let shutdown_ok = matches!(confirmation, ShutdownStatus::ConfirmRequired { .. })
        && matches!(stopping, ShutdownStatus::Stopping { .. })
        && cancelled
        && matches!(timeout, ShutdownStatus::TimedOut { .. })
        && shutdown.request_close(now) == ShutdownStatus::Ready
        && shutdown.register("late".into()).is_none();
    let module_checks = state.registry.modules.self_checks(&context);
    let modules_ok = module_checks.values().all(|group| group["ok"] == true);
    // L11a: each LiveClip group is a release gate key of its own (DESIGN §3.2). A group the
    // module did not report stays absent, and aixkom_self_test::run fails it closed.
    let liveclip_groups: serde_json::Map<String, Value> = module_checks
        .get("liveclip")
        .into_iter()
        .flat_map(|module| {
            aixkom_self_test::LIVECLIP_GROUPS
                .iter()
                .filter_map(|name| Some(((*name).to_owned(), module.get(*name)?["ok"].clone())))
        })
        .collect();
    let method_catalog: Vec<_> = state
        .methods
        .iter()
        .map(|method| {
            json!({
                "spec": method,
                "module_id": state.registry.modules.owner(&method.name),
                "handler": method.status != MigrationStatus::NotMigrated,
            })
        })
        .collect();
    let mut report = json!({"ok": contract_ok, "version": VERSION, "data_root": state.info.data_root,
      "method_count": state.methods.len(), "contract_ok": contract_ok, "production_dir_blocked": blocked,
      "dispatch_checked_count": method_checks.len(), "method_checks": method_checks,
      "method_catalog": method_catalog, "bridge_features": features,
      "module_capabilities": bootstrap["data"]["module_capabilities"],
      "module_checks": module_checks,
      "checks": {
        "methods_registered_and_status_consistent": methods_match && not_migrated && transitional,
        "production_path_rejected_without_access": blocked,
        "ping": ping() == "pong",
        "shutdown_contract": shutdown_ok,
        "empty_root_bootstrap": empty && bootstrap["ok"] == true
            && bootstrap["data"]["items"] == json!([]),
         "modules_ok": modules_ok,
    }});
    if let Some(checks) = report["checks"].as_object_mut() {
        checks.extend(liveclip_groups);
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn injected_local_app_data_blocks_other_users_case_trailing_and_verbatim_paths() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().join("OtherUser/AppData/Local");
        for local in [
            base.clone(),
            PathBuf::from(format!("{}\\", base.display())),
            PathBuf::from(format!(r"\\?\{}", base.display())),
        ] {
            let guard = local_guard(Ok(local.clone()), Some(local)).unwrap();
            assert!(guard.checks_production());
            let production = base.join("AIXKOM电商工具箱");
            for candidate in [
                production.clone(),
                production.join("child"),
                PathBuf::from(production.to_string_lossy().to_uppercase()),
                PathBuf::from(format!(r"\\?\{}\", production.display())),
            ] {
                assert_eq!(
                    guard.resolve(Some(&candidate)).unwrap_err().kind(),
                    io::ErrorKind::PermissionDenied
                );
            }
        }
    }

    #[test]
    fn missing_local_app_data_fails_and_environment_fallback_is_guarded() {
        assert!(local_guard(Err(io::Error::other("unavailable")), None).is_err());
        let temp = tempfile::tempdir().unwrap();
        let local = temp.path().join("FallbackLocal");
        assert!(
            local_guard(Err(io::Error::other("unavailable")), Some(local))
                .unwrap()
                .checks_production()
        );
        assert!(local_guard(Ok(PathBuf::new()), None).is_err());
    }
}
