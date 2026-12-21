use crate::{
    AppInfo, DOMAINS, ShellState,
    data_root::DataRootGuard,
    handlers::{AssetContext, Context, Registry},
    modules::{
        Assembly, Capability, CapabilityQuery, DESCRIPTORS, Descriptor, Host, State, assemble,
        task_ids,
    },
};
use aixkom_contracts::{BridgeReply, BridgeRequest, ShutdownCoordinator, load_methods};
use serde_json::{Value, json};
use std::{any::Any, cell::RefCell, io, path::Path, sync::Mutex, time::Duration};

fn fixture_handler(_: &Context<'_>, args: &[Value]) -> BridgeReply {
    BridgeReply::success(json!(args))
}

fn fixture_init(_: &Path, _: Host) -> io::Result<State> {
    Ok(Box::new(()))
}

fn fixture_available(_: &dyn Any, _: &Path, _: CapabilityQuery) -> Capability {
    Capability::Available
}

fn fixture_closed(_: &dyn Any, _: &Path, _: CapabilityQuery) -> Capability {
    Capability::Unavailable {
        reason_code: "disabled",
        message: "模块已关闭。",
    }
}

fn fixture_missing(_: &dyn Any, _: &Path, _: CapabilityQuery) -> Capability {
    Capability::Unavailable {
        reason_code: "resource_missing",
        message: "模块资源缺失。",
    }
}

static ALPHA: Descriptor = Descriptor {
    module_id: "test-alpha",
    domains: &[(
        "fixture",
        &[
            ("fixture_zeta", fixture_handler),
            ("fixture_alpha", fixture_handler),
        ],
    )],
    compat_methods: &[],
    methods_json: include_str!("fixtures/alpha.methods.json"),
    initialize: fixture_init,
    capability: fixture_available,
    lifecycle: None,
    self_check: None,
    resources_json: None,
};

static BETA: Descriptor = Descriptor {
    module_id: "test-beta",
    domains: &[("fixture", &[("fixture_beta", fixture_handler)])],
    methods_json: include_str!("fixtures/beta.methods.json"),
    ..ALPHA
};

static CLOSED: Descriptor = Descriptor {
    capability: fixture_closed,
    ..BETA
};
static MISSING: Descriptor = Descriptor {
    capability: fixture_missing,
    ..BETA
};

fn with_fixtures(fixtures: &[&'static Descriptor]) -> io::Result<Assembly> {
    let descriptors: Vec<_> = DESCRIPTORS.iter().chain(fixtures).copied().collect();
    assemble(DOMAINS, &descriptors)
}

#[test]
fn extends_compatible_methods_in_module_and_fragment_order_and_dispatches() {
    let production = Assembly::production().unwrap();
    let legacy = load_methods().unwrap();
    let task_ids = task_ids().unwrap();
    assert!(
        legacy
            .iter()
            .all(|spec| task_ids.contains(&spec.owner_task))
    );
    assert_eq!(
        production.domains[..DOMAINS.len()]
            .iter()
            .map(|domain| domain[0].0)
            .collect::<Vec<_>>(),
        DOMAINS.iter().map(|domain| domain[0].0).collect::<Vec<_>>()
    );

    let assembly = with_fixtures(&[&BETA, &ALPHA]).unwrap();
    assert_eq!(
        serde_json::to_vec(&assembly.methods[..legacy.len()]).unwrap(),
        serde_json::to_vec(&legacy).unwrap()
    );
    assert_eq!(
        assembly.methods[legacy.len()..]
            .iter()
            .map(|spec| spec.name.as_str())
            .filter(|name| name.starts_with("fixture_"))
            .collect::<Vec<_>>(),
        [
            "fixture_zeta",
            "fixture_alpha",
            "fixture_planned",
            "fixture_beta"
        ]
    );

    let temp = tempfile::tempdir().unwrap();
    let run = |assembly: Assembly, method: &str, args| {
        let root = temp.path();
        let state = ShellState {
            registry: Registry::new(&assembly, root, Host::Isolated).unwrap(),
            info: AppInfo::from_methods(root.to_owned(), &assembly.methods),
            methods: assembly.methods,
            assets: AssetContext::new(root.join("assets"), DataRootGuard::new(root, root).unwrap())
                .unwrap(),
            events: Default::default(),
            shutdown: Mutex::new(ShutdownCoordinator::new(Duration::from_secs(10))),
        };
        let context = Context {
            state: &state,
            window: None,
        };
        serde_json::to_value(state.registry.dispatch(
            &context,
            &BridgeRequest {
                method: method.into(),
                args,
                request_id: "l10a".into(),
            },
        ))
        .unwrap()
    };
    assert_eq!(
        run(assembly, "fixture_zeta", vec![json!(3)]),
        json!({"ok":true,"data":[3]})
    );
    for (descriptor, code, message) in [
        (&CLOSED, "disabled", "模块已关闭。"),
        (&MISSING, "resource_missing", "模块资源缺失。"),
    ] {
        let assembly = with_fixtures(&[descriptor]).unwrap();
        assert!(
            assembly
                .methods
                .iter()
                .any(|spec| spec.name == "fixture_beta")
        );
        assert_eq!(
            run(assembly, "fixture_beta", vec![]),
            json!({
                "ok":false, "code":"invalid_args", "error":format!("{message} [{code}]"),
            })
        );
    }
    assert_eq!(
        run(with_fixtures(&[&ALPHA]).unwrap(), "fixture_planned", vec![])["code"],
        "not_migrated"
    );
    assert_eq!(
        run(production, "fixture_beta", vec![])["error"],
        "请求的桥接方法未注册。"
    );
}

#[test]
fn rejects_invalid_fragments_resources_and_handlers() {
    static DUPLICATE: Descriptor = Descriptor {
        methods_json: r#"[{"name":"bootstrap","params":[],"required_args":0,"domain":"fixture","status":"migrated","owner_task":"L10a"}]"#,
        ..BETA
    };
    static EMPTY_OWNER: Descriptor = Descriptor {
        methods_json: r#"[{"name":"fixture_beta","params":[],"required_args":0,"domain":"fixture","status":"migrated","owner_task":""}]"#,
        ..BETA
    };
    static UNKNOWN_OWNER: Descriptor = Descriptor {
        methods_json: r#"[{"name":"fixture_beta","params":[],"required_args":0,"domain":"fixture","status":"migrated","owner_task":"L10"}]"#,
        ..BETA
    };
    static BAD_ARITY: Descriptor = Descriptor {
        methods_json: r#"[{"name":"fixture_beta","params":[],"required_args":1,"domain":"fixture","status":"migrated","owner_task":"L10a"}]"#,
        ..BETA
    };
    static REPEATED_PARAM: Descriptor = Descriptor {
        methods_json: r#"[{"name":"fixture_beta","params":["a","a"],"required_args":1,"domain":"fixture","status":"migrated","owner_task":"L10a"}]"#,
        ..BETA
    };
    static BAD_STATUS: Descriptor = Descriptor {
        methods_json: r#"[{"name":"fixture_beta","params":[],"required_args":0,"domain":"fixture","status":"ready","owner_task":"L10a"}]"#,
        ..BETA
    };
    static WRONG_DOMAIN: Descriptor = Descriptor {
        domains: &[("wrong", &[("fixture_beta", fixture_handler)])],
        ..BETA
    };
    static MISSING_HANDLER: Descriptor = Descriptor {
        domains: &[("fixture", &[])],
        ..BETA
    };
    static DUPLICATE_HANDLER: Descriptor = Descriptor {
        domains: &[(
            "fixture",
            &[
                ("fixture_beta", fixture_handler),
                ("fixture_beta", fixture_handler),
            ],
        )],
        ..BETA
    };
    static UNKNOWN_COMPAT: Descriptor = Descriptor {
        compat_methods: &["not_registered"],
        ..BETA
    };
    static ESCAPING_RESOURCE: Descriptor = Descriptor {
        resources_json: Some(
            r#"{"module_id":"test-beta","bundled_files":[],"legacy_runtime_layout":[{"path":"../sample","platform":"windows","required":true,"source":"fixture"}]}"#,
        ),
        ..BETA
    };
    for descriptor in [
        &DUPLICATE,
        &EMPTY_OWNER,
        &UNKNOWN_OWNER,
        &BAD_ARITY,
        &REPEATED_PARAM,
        &BAD_STATUS,
        &WRONG_DOMAIN,
        &MISSING_HANDLER,
        &DUPLICATE_HANDLER,
        &UNKNOWN_COMPAT,
        &ESCAPING_RESOURCE,
    ] {
        assert!(with_fixtures(&[descriptor]).is_err());
    }
    assert!(with_fixtures(&[&BETA, &BETA]).is_err());
}

thread_local! { static RELEASED: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) }; }

fn record_release(state: &dyn Any) {
    RELEASED.with_borrow_mut(|released| released.push(*state.downcast_ref::<u8>().unwrap()));
}

#[test]
fn releases_initialized_states_in_reverse_order_on_failure() {
    static FIRST: Descriptor = Descriptor {
        module_id: "a",
        initialize: |_, _| Ok(Box::new(1_u8)),
        lifecycle: Some(record_release),
        ..ALPHA
    };
    static SECOND: Descriptor = Descriptor {
        module_id: "b",
        initialize: |_, _| Ok(Box::new(2_u8)),
        lifecycle: Some(record_release),
        ..BETA
    };
    static FAIL: Descriptor = Descriptor {
        module_id: "c",
        methods_json: "[]",
        domains: &[],
        initialize: |_, _| Err(io::Error::other("fixture failure")),
        ..BETA
    };
    let temp = tempfile::tempdir().unwrap();
    let assembly = with_fixtures(&[&FAIL, &FIRST, &SECOND]).unwrap();
    assert!(Registry::new(&assembly, temp.path(), Host::Isolated).is_err());
    RELEASED.with_borrow(|released| assert_eq!(released.as_slice(), [2, 1]));
}
