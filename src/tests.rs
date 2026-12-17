//! Retain the controller's ABI fixture for malformed and interrupted providers.
//! This subprocess contains no real provider or public endpoint.
use super::*;
use libloading::Library;
use rptadv_echo_ipc::{Binding, Direct};
use std::process::Command;

const PROVIDER: &str = "librptadv_echolink.so.1";

fn fake_owner(closing: Arc<AtomicBool>) -> Frontend {
    let directory = std::env::var_os("RPT_ADVANCED_LIBDIR").unwrap();
    Frontend::new(directory.into(), closing)
}

fn binding() -> Binding {
    Binding {
        port: Uuid::new_v4(),
        account: Uuid::new_v4(),
        version: Uuid::new_v4(),
        proxy_credential_version: None,
        label: 524950,
    }
}

fn stage(owner: &mut Frontend, key: Binding, attempt: u64, role: u32, wire: u32) -> bool {
    let mut settings: Box<Direct> =
        serde_json::from_str(include_str!("../tests/direct.json")).unwrap();
    settings.node_number = wire;
    owner
        .dispatch(
            Operation::Row {
                attempt,
                key,
                role,
                jitter: [40, 80, 240],
                settings,
            },
            CredentialSpans {
                directory: Some(b"local"),
                proxy: None,
            },
        )
        .is_ok()
}
fn begin(owner: &mut Frontend, basis: u64, attempt: u64) {
    owner
        .dispatch(
            Operation::Begin { basis, attempt },
            CredentialSpans::default(),
        )
        .unwrap();
}
fn step(owner: &mut Frontend, attempt: u64, phase: u32) -> bool {
    owner
        .dispatch(
            Operation::Step { attempt, phase },
            CredentialSpans::default(),
        )
        .is_ok()
}
fn select(key: Binding, wire: u32) -> (Frontend, Arc<AtomicBool>) {
    let closing = Arc::new(AtomicBool::new(false));
    let mut owner = fake_owner(Arc::clone(&closing));
    begin(&mut owner, 0, 1);
    assert!(stage(&mut owner, key, 1, 1, wire));
    for phase in [1, 2, 4] {
        assert!(step(&mut owner, 1, phase));
    }
    (owner, closing)
}

#[test]
fn managed_abi_faults() {
    if std::env::var_os("RPTADV_ECHO_OWNER_CHILD").is_none() {
        let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
        std::fs::create_dir(&dir).unwrap();
        // Resolve the pinned test fixture beside the peer-support ABI. Never
        // vendor a second copy of the provider or build it into the service.
        let target = format!("{}-unknown-linux-gnu", std::env::consts::ARCH);
        let output = Command::new(env!("CARGO"))
            .args([
                "metadata",
                "--format-version=1",
                "--locked",
                "--offline",
                "--filter-platform",
                &target,
            ])
            .output()
            .unwrap();
        assert!(output.status.success());
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let dep = report["packages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == "rptadv-peer-support")
            .unwrap();
        let path = std::path::Path::new(dep["manifest_path"].as_str().unwrap());
        let source = path.parent().unwrap().join("tests/fixtures/echo_owner.rs");
        let ok = Command::new("rustc")
            .args([
                "--edition=2024",
                "--crate-type=cdylib",
                "-Dwarnings",
                "--cfg",
                "managed",
                "--cfg",
                "network",
            ])
            .arg(source)
            .arg("-o")
            .arg(dir.join(PROVIDER))
            .status()
            .unwrap();
        assert!(ok.success());
        let mut search = vec![dir.clone()];
        search.extend(std::env::split_paths(
            &std::env::var_os("LD_LIBRARY_PATH").unwrap(),
        ));
        for (scenario, expected) in [("ok", 0), ("fatal", 1)] {
            let status = Command::new(std::env::current_exe().unwrap())
                .env("RPTADV_ECHO_OWNER_CHILD", scenario)
                .env("LD_LIBRARY_PATH", std::env::join_paths(&search).unwrap())
                .args(["--exact", "tests::managed_abi_faults", "--nocapture"])
                .status()
                .unwrap();
            assert_eq!(status.code(), Some(expected));
        }
        std::fs::remove_dir_all(dir).unwrap();
        return;
    }

    let provider = unsafe { Library::new(PROVIDER) }.unwrap();
    let fault =
        unsafe { provider.get::<unsafe extern "C" fn(usize)>(b"fixture_record_fault\0") }.unwrap();
    let event =
        unsafe { provider.get::<unsafe extern "C" fn(u32, u64, u64)>(b"fixture_account_event\0") }
            .unwrap();
    let offer = unsafe {
        provider.get::<unsafe extern "C" fn(u32) -> u32>(b"fixture_offer_published_peer\0")
    }
    .unwrap();
    let pending =
        unsafe { provider.get::<unsafe extern "C" fn() -> usize>(b"fixture_pending_exchanges\0") }
            .unwrap();
    let contexts =
        unsafe { provider.get::<unsafe extern "C" fn() -> usize>(b"fixture_contexts\0") }.unwrap();
    let key = binding();
    if std::env::var("RPTADV_ECHO_OWNER_CHILD").unwrap() == "fatal" {
        let (owner, _) = select(key, 8);
        unsafe { fault(80) };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(retire(Arc::new(Mutex::new(owner))));
        panic!("failed quiescence must not return to a running owner");
    }
    {
        let mut owner = fake_owner(Default::default());
        begin(&mut owner, 0, 1);
        assert!(step(&mut owner, 1, 4));
        begin(&mut owner, 0, 2);
        assert!(!stage(&mut owner, binding(), 2, 3, 8));
        for i in 0..256 {
            let mut row = binding();
            row.label = 1000 + i;
            assert!(stage(&mut owner, row, 2, 1, 8));
        }
        assert!(!stage(&mut owner, binding(), 2, 1, 8));
        assert!(step(&mut owner, 2, 4));
        owner.stop().unwrap();
    }
    {
        let (mut owner, _) = select(key, 8);
        assert_eq!(
            unsafe { offer(0) },
            0,
            "a published account never grants QSO authority"
        );
        for issue in [40, 41] {
            unsafe { fault(issue) };
            assert!(
                owner
                    .dispatch(Operation::Observe(key), CredentialSpans::default())
                    .is_err()
            );
        }
        unsafe { fault(0) };
        for (state, generation) in [(4, 4), (2, 0), (2, 5)] {
            unsafe { event(state, generation, generation) };
            assert!(
                owner
                    .dispatch(Operation::Observe(key), CredentialSpans::default())
                    .is_err()
            );
        }
        unsafe { event(2, 4, 4) };
        assert!(
            owner
                .dispatch(Operation::Observe(key), CredentialSpans::default())
                .is_ok()
        );
        begin(&mut owner, 1, 2);
        assert!(stage(&mut owner, key, 2, 2, 42));
        assert!(!step(&mut owner, 2, 1));
        assert!(!stage(&mut owner, key, 2, 2, 8));
        assert!(!step(&mut owner, 2, 4));
        for phase in [3, 4] {
            assert!(step(&mut owner, 2, phase));
        }
        begin(&mut owner, 1, 3);
        assert!(stage(&mut owner, key, 3, 3, 8));
        unsafe { fault(80) };
        assert!(!step(&mut owner, 3, 1));
        assert!(!step(&mut owner, 3, 3));
        assert!(!step(&mut owner, 3, 4));
        assert!(owner.stop().is_err());
        assert_eq!(
            unsafe { contexts() },
            1,
            "callback storage must survive a failed stop"
        );
        unsafe { fault(0) };
        owner.stop().unwrap();
        assert_eq!(unsafe { contexts() }, 0);
    }
    {
        let (mut owner, _) = select(key, 43);
        begin(&mut owner, 1, 2);
        assert!(stage(&mut owner, key, 2, 2, 43));
        assert!(step(&mut owner, 2, 1));
        unsafe { event(2, 5, 5) };
        assert!(!step(&mut owner, 2, 3));
        assert!(!step(&mut owner, 2, 2));
        assert!(!step(&mut owner, 2, 4));
        owner.stop().unwrap();
        unsafe { event(2, 4, 4) };
    }
    for close in [false, true] {
        let (mut owner, closing) = select(key, 8);
        begin(&mut owner, 1, 2);
        assert!(stage(&mut owner, key, 2, 2, 8));
        unsafe { fault(81) };
        let before = unsafe { pending() };
        std::thread::scope(|scope| {
            let join = scope.spawn(|| step(&mut owner, 2, 1));
            let start = std::time::Instant::now();
            while unsafe { pending() } == before && start.elapsed() < Duration::from_secs(3) {
                std::thread::sleep(Duration::from_millis(2));
            }
            let seen = unsafe { pending() };
            if close {
                closing.store(true, Ordering::Release);
            } else {
                unsafe { fault(0) };
            }
            assert_eq!(join.join().unwrap(), !close);
            assert!(seen > before);
        });
        unsafe { fault(0) };
        assert_eq!(step(&mut owner, 2, 3), !close);
        owner.stop().unwrap();
    }
    assert_eq!(unsafe { contexts() }, 0);
}
