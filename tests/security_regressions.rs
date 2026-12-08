use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn ernos_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_ernos"))
}

fn unique_temp_dir(label: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "ernos_sec_{}_{}_{}",
        label,
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

struct TempDir(PathBuf);
impl TempDir {
    fn new(label: &str) -> Self {
        Self(unique_temp_dir(label))
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn compile_c_harness(dir: &Path, name: &str, c_body: &str, asan: bool) -> PathBuf {
    let root = repo_root();
    let rt_c = root.join("runtime/ep_runtime.c");
    let bi_c = root.join("runtime/ep_builtins.c");
    let src_path = dir.join(format!("{}.c", name));
    let bin_path = dir.join(name);

    let full_c = format!(
        "#include \"{}\"\n#include \"{}\"\n{}\n",
        rt_c.display(),
        bi_c.display(),
        c_body
    );
    fs::write(&src_path, full_c).expect("write C harness");

    let mut cmd = Command::new("clang");
    cmd.arg("-O1")
        .arg("-g")
        .arg(&src_path)
        .arg("-o")
        .arg(&bin_path)
        .arg("-lpthread");
    if asan {
        cmd.arg("-fsanitize=address");
    }
    let out = cmd.output().expect("invoke clang");
    assert!(
        out.status.success(),
        "clang failed for {}:\nstdout: {}\nstderr: {}",
        name,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    bin_path
}

fn compile_ep_program(dir: &Path, name: &str, ep_source: &str) -> PathBuf {
    let stdlib_link = dir.join("stdlib");
    if !stdlib_link.exists() {
        let _ = symlink(repo_root().join("stdlib"), &stdlib_link);
    }
    let ep_path = dir.join(format!("{}.ep", name));
    fs::write(&ep_path, ep_source).expect("write .ep source");
    let out = Command::new(ernos_bin())
        .current_dir(repo_root())
        .arg(&ep_path)
        .output()
        .expect("invoke ernos compiler");
    assert!(
        out.status.success(),
        "ernos failed to compile {}:\nstdout: {}\nstderr: {}",
        name,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    dir.join(name)
}

#[test]
fn package_install_and_publish_reject_path_traversal_before_touching_fs() {
    let tmp = TempDir::new("pkg_traversal");
    let fake_home = tmp.path().join("home");
    let project = tmp.path().join("proj");
    let sentinel_dir = tmp.path().join("sentinel_target");
    fs::create_dir_all(&fake_home).unwrap();
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&sentinel_dir).unwrap();
    let sentinel_file = sentinel_dir.join("keep.txt");
    fs::write(&sentinel_file, "do-not-delete").unwrap();

    // 1. Absolute dependency name attempting to delete sentinel_dir
    let manifest_abs = format!(
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[dependencies]\n{} = \"1.0.0\"\n",
        sentinel_dir.display()
    );
    fs::write(project.join("ernos.toml"), manifest_abs).unwrap();
    let out = Command::new(ernos_bin())
        .current_dir(&project)
        .env("HOME", &fake_home)
        .args(["package", "install"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "absolute dep name must fail");
    assert!(sentinel_file.exists(), "sentinel file must NOT be deleted!");

    // 2. Relative traversal in dependency name
    let manifest_rel = "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[dependencies]\n../sentinel_target = \"1.0.0\"\n";
    fs::write(project.join("ernos.toml"), manifest_rel).unwrap();
    let out = Command::new(ernos_bin())
        .current_dir(&project)
        .env("HOME", &fake_home)
        .args(["package", "install"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "../ dep name must fail");
    assert!(sentinel_file.exists(), "sentinel file must survive ../ dep");

    // 3. Traversal in dependency version
    let manifest_ver = "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[dependencies]\ngood = \"../../escape\"\n";
    fs::write(project.join("ernos.toml"), manifest_ver).unwrap();
    let out = Command::new(ernos_bin())
        .current_dir(&project)
        .env("HOME", &fake_home)
        .args(["package", "install"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "../ dep version must fail");

    // 4. Traversal in package name & version during publish
    let manifest_pub_bad = "[package]\nname = \"../escape_pkg\"\nversion = \"1.0.0\"\n";
    fs::write(project.join("ernos.toml"), manifest_pub_bad).unwrap();
    let out = Command::new(ernos_bin())
        .current_dir(&project)
        .env("HOME", &fake_home)
        .args(["package", "publish"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "traversal package name must fail publish");

    let manifest_pub_bad_ver = "[package]\nname = \"okpkg\"\nversion = \"../1.0.0\"\n";
    fs::write(project.join("ernos.toml"), manifest_pub_bad_ver).unwrap();
    let out = Command::new(ernos_bin())
        .current_dir(&project)
        .env("HOME", &fake_home)
        .args(["package", "publish"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "traversal package version must fail publish");
}

#[test]
fn package_install_rejects_symlink_root_and_unlinks_symlink_entry_and_allows_normal_flow() {
    let tmp = TempDir::new("pkg_symlink");
    let fake_home = tmp.path().join("home");
    let pkg_src = tmp.path().join("goodlib");
    let consumer = tmp.path().join("consumer");
    let outside_dir = tmp.path().join("outside");
    fs::create_dir_all(&fake_home).unwrap();
    fs::create_dir_all(&pkg_src).unwrap();
    fs::create_dir_all(&consumer).unwrap();
    fs::create_dir_all(&outside_dir).unwrap();
    let outside_sentinel = outside_dir.join("precious.txt");
    fs::write(&outside_sentinel, "keep-me").unwrap();

    // Publish a legitimate package into fake_home registry
    fs::write(
        pkg_src.join("ernos.toml"),
        "[package]\nname = \"goodlib\"\nversion = \"1.2.3\"\n",
    )
    .unwrap();
    fs::write(pkg_src.join("lib.ep"), "define answer:\n    return 42\n").unwrap();
    let pub_out = Command::new(ernos_bin())
        .current_dir(&pkg_src)
        .env("HOME", &fake_home)
        .args(["package", "publish"])
        .output()
        .unwrap();
    assert!(
        pub_out.status.success(),
        "normal publish must succeed: {}",
        String::from_utf8_lossy(&pub_out.stderr)
    );

    fs::write(
        consumer.join("ernos.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\ngoodlib = \"1.2.3\"\n",
    )
    .unwrap();

    // 1. Symlinked ernos_modules root must be rejected without touching target
    symlink(&outside_dir, consumer.join("ernos_modules")).unwrap();
    let out = Command::new(ernos_bin())
        .current_dir(&consumer)
        .env("HOME", &fake_home)
        .args(["package", "install"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "symlinked ernos_modules root must be rejected");
    assert!(outside_sentinel.exists(), "outside dir must not be harmed");

    // 2. Replace ernos_modules with a real dir containing a symlinked entry 'goodlib' -> outside_dir
    fs::remove_file(consumer.join("ernos_modules")).unwrap();
    fs::create_dir_all(consumer.join("ernos_modules")).unwrap();
    symlink(&outside_dir, consumer.join("ernos_modules/goodlib")).unwrap();

    let out = Command::new(ernos_bin())
        .current_dir(&consumer)
        .env("HOME", &fake_home)
        .args(["package", "install"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "install replacing symlinked package entry must succeed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(outside_sentinel.exists(), "symlink target must remain intact");
    let installed_meta = fs::symlink_metadata(consumer.join("ernos_modules/goodlib")).unwrap();
    assert!(installed_meta.file_type().is_dir(), "installed goodlib should be a real directory");
    assert!(consumer.join("ernos_modules/goodlib/lib.ep").exists());
}

#[test]
fn command_output_can_exceed_64k_under_asan() {
    let tmp = TempDir::new("cmd_70k");
    let harness = compile_c_harness(
        tmp.path(),
        "cmd_70k",
        r#"
int main(int argc, char** argv) {
    init_ep_args(argc, argv);
    long long out_ptr = ep_run_command((long long)"dd if=/dev/zero bs=1000 count=70 2>/dev/null | tr '\\0' 'A'");
    const char* s = (const char*)out_ptr;
    if (!s) return 2;
    size_t len = strlen(s);
    if (len != 70000) {
        fprintf(stderr, "unexpected length: %zu\n", len);
        return 3;
    }
    for (size_t i = 0; i < len; i++) {
        if (s[i] != 'A') return 4;
    }
    if (!ep_gc_find((void*)out_ptr)) {
        fprintf(stderr, "ep_run_command output is not GC-owned\n");
        return 5;
    }
    return 0;
}
"#,
        true,
    );
    let out = Command::new(&harness)
        .env("ASAN_OPTIONS", "detect_leaks=0")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "70KB ep_run_command ASan test failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn http_client_rejects_oversized_headers_and_caps_12mib_response() {
    let tmp = TempDir::new("http_client");

    // Server 1: normal OK response
    let ok_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let ok_port = ok_listener.local_addr().unwrap().port();
    let ok_handle = thread::spawn(move || {
        if let Ok((mut stream, _)) = ok_listener.accept() {
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello");
        }
    });

    // Server 2: 12 MiB response (exceeds 10 MiB limit)
    let big_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let big_port = big_listener.local_addr().unwrap().port();
    let big_handle = thread::spawn(move || {
        if let Ok((mut stream, _)) = big_listener.accept() {
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 12582912\r\n\r\n");
            let chunk = vec![b'X'; 65536];
            for _ in 0..192 {
                if stream.write_all(&chunk).is_err() {
                    break;
                }
            }
        }
    });

    let c_body = format!(
        r#"
int main(int argc, char** argv) {{
    init_ep_args(argc, argv);

    /* 1. Oversized headers (>4096 bytes) must be rejected before send (no stack over-read) */
    char big_hdr[5000];
    memset(big_hdr, 'A', sizeof(big_hdr) - 1);
    big_hdr[sizeof(big_hdr) - 1] = '\0';
    long long r1 = ep_http_request((long long)"GET", (long long)"http://127.0.0.1:{ok_port}/", (long long)big_hdr, (long long)"");
    const char* s1 = (const char*)r1;
    if (!s1 || strncmp(s1, "Error:", 6) != 0) {{
        fprintf(stderr, "expected Error for oversized headers, got: %s\n", s1 ? s1 : "(null)");
        return 2;
    }}
    if (!ep_gc_find((void*)r1)) {{
        fprintf(stderr, "oversized header error not GC-owned\n");
        return 3;
    }}

    /* 2. Normal request succeeds and returns GC-owned body */
    long long r2 = ep_http_request((long long)"GET", (long long)"http://127.0.0.1:{ok_port}/ok", (long long)"", (long long)"");
    const char* s2 = (const char*)r2;
    if (!s2 || strcmp(s2, "hello") != 0) {{
        fprintf(stderr, "expected hello, got: %s\n", s2 ? s2 : "(null)");
        return 4;
    }}
    if (!ep_gc_find((void*)r2)) {{
        fprintf(stderr, "normal response not GC-owned\n");
        return 5;
    }}

    /* 3. 12 MiB response is capped with explicit size error */
    long long r3 = ep_http_request((long long)"GET", (long long)"http://127.0.0.1:{big_port}/big", (long long)"", (long long)"");
    const char* s3 = (const char*)r3;
    if (!s3 || strstr(s3, "10 MiB") == NULL) {{
        fprintf(stderr, "expected 10 MiB size error, got: %s\n", s3 ? s3 : "(null)");
        return 6;
    }}
    if (!ep_gc_find((void*)r3)) {{
        fprintf(stderr, "12 MiB error string not GC-owned\n");
        return 7;
    }}
    return 0;
}}
"#,
        ok_port = ok_port,
        big_port = big_port
    );

    let harness = compile_c_harness(tmp.path(), "http_client", &c_body, true);
    let out = Command::new(&harness)
        .env("ASAN_OPTIONS", "detect_leaks=0")
        .output()
        .unwrap();
    let _ = ok_handle.join();
    let _ = big_handle.join();
    assert!(
        out.status.success(),
        "http_client ASan test failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn play_sound_and_osascript_notify_resist_command_injection() {
    let tmp = TempDir::new("cmd_inject");
    let marker1 = tmp.path().join("pwn_sound");
    let marker2 = tmp.path().join("pwn_notify");

    let ep_src = format!(
        r#"
import "stdlib/bridge/libnotify"

define main:
    set r1 to ep_play_sound("nonexistent'; touch {m1}; #")
    set r2 to ep_play_sound("$(touch {m1})")
    set r3 to show_notification("title\" & do shell script \"touch {m2}\" & \"" and "body'; touch {m2}; $(touch {m2})")
    return 0
"#,
        m1 = marker1.display(),
        m2 = marker2.display()
    );

    let bin = compile_ep_program(tmp.path(), "inject_test", &ep_src);
    let out = Command::new(&bin).output().unwrap();
    assert!(
        out.status.success(),
        "inject_test failed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    thread::sleep(Duration::from_millis(200));
    assert!(!marker1.exists(), "ep_play_sound executed injected shell command!");
    assert!(!marker2.exists(), "libnotify/osascript executed injected command!");
}

#[test]
fn net_recv_bytes_rejects_short_read_and_websocket_handles_truncated_frame() {
    let tmp = TempDir::new("ws_trunc");

    // Server sends a masked text frame claiming 12 bytes of payload, 4-byte mask key,
    // only 3 payload bytes, then closes the socket.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let srv = thread::spawn(move || {
        if let Ok((mut s, _)) = listener.accept() {
            // FIN=1 opcode=1 (0x81), MASK=1 len=12 (0x8c), mask=1,2,3,4, only 3 bytes of payload
            let frame: [u8; 9] = [0x81, 0x8c, 1, 2, 3, 4, 0x41, 0x42, 0x43];
            let _ = s.write_all(&frame);
            drop(s);
        }
        // Second connection for direct ep_net_recv_bytes short read
        if let Ok((mut s, _)) = listener.accept() {
            let _ = s.write_all(b"abc");
            drop(s);
        }
    });

    let ep_src = format!(
        r#"
import "stdlib/websocket"

define main:
    set fd1 to net_connect("127.0.0.1" and {port})
    if fd1 < 0:
        return 2
    set msg to ws_read_frame(fd1)
    set ok to net_close(fd1)
    if string_length(msg) != 0:
        return 3

    set fd2 to net_connect("127.0.0.1" and {port})
    if fd2 < 0:
        return 4
    set raw to ep_net_recv_bytes(fd2 and 10)
    set ok to net_close(fd2)
    if raw != 0:
        return 5
    return 0
"#,
        port = port
    );

    let bin = compile_ep_program(tmp.path(), "ws_trunc_test", &ep_src);
    let out = Command::new(&bin).output().unwrap();
    let _ = srv.join();
    assert!(
        out.status.success(),
        "truncated ws_read_frame / ep_net_recv_bytes failed: status={:?} stderr={}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn net_send_raw_closed_peer_does_not_raise_sigpipe() {
    let tmp = TempDir::new("sigpipe");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let srv = thread::spawn(move || {
        if let Ok((s, _)) = listener.accept() {
            drop(s);
        }
    });

    let c_body = format!(
        r#"
int main(int argc, char** argv) {{
    init_ep_args(argc, argv);
    long long fd = ep_net_connect("127.0.0.1", {port});
    if (fd < 0) return 2;
    ep_sleep_ms(50);
    char payload[4096];
    memset(payload, 'Z', sizeof(payload));
    for (int i = 0; i < 16; i++) {{
        ep_net_send_raw(fd, (long long)payload, (long long)sizeof(payload));
        ep_sleep_ms(5);
    }}
    ep_net_close(fd);
    return 0;
}}
"#,
        port = port
    );

    let harness = compile_c_harness(tmp.path(), "sigpipe_test", &c_body, false);
    let out = Command::new(&harness).output().unwrap();
    let _ = srv.join();
    assert!(
        out.status.success(),
        "ep_net_send_raw died on SIGPIPE: status={:?} stderr={}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn http_server_caps_pending_requests_budget_workers_and_disposes_builders() {
    let tmp = TempDir::new("http_limits");

    // 1. Unit check worker cap (64), shared 16 MiB budget, and builder disposal under ASan
    let c_body = r#"
int main(int argc, char** argv) {
    init_ep_args(argc, argv);

    /* Worker cap = 64 */
    for (int i = 0; i < 64; i++) {
        if (ep_http_try_acquire_worker() != 1) return 2;
    }
    if (ep_http_try_acquire_worker() != 0) return 3;
    for (int i = 0; i < 64; i++) {
        ep_http_release_worker();
    }
    if (ep_http_try_acquire_worker() != 1) return 4;
    ep_http_release_worker();

    /* Shared 16 MiB in-flight byte budget */
    const long long EIGHT_MIB = 8LL * 1024LL * 1024LL;
    if (ep_http_reserve_bytes(EIGHT_MIB) != 1) return 5;
    if (ep_http_reserve_bytes(EIGHT_MIB) != 1) return 6;
    if (ep_http_reserve_bytes(1) != 0) return 7;
    ep_http_release_bytes(EIGHT_MIB);
    if (ep_http_reserve_bytes(1024) != 1) return 8;
    ep_http_release_bytes(EIGHT_MIB + 1024);

    /* Builder creation, append, disposal (must not leak or crash on NULL) */
    if (ep_sb_free(0) != 0) return 9;
    if (ep_sb_append(0, (long long)"x") != 0) return 10;
    for (int i = 0; i < 200; i++) {
        long long sb = ep_sb_create(0);
        if (!sb) return 11;
        if (!ep_sb_append(sb, (long long)"GET /bad HTTP/1.1\r\n")) return 12;
        ep_sb_free(sb);
    }
    return 0;
}
"#;
    let unit_bin = compile_c_harness(tmp.path(), "http_budget_unit", c_body, true);
    let out = Command::new(&unit_bin)
        .env("ASAN_OPTIONS", "detect_leaks=0")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "http budget/builder unit test failed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );

    // 2. Live HTTP server pending-queue cap: submit 65 complete requests without consuming any
    let probe = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = probe.local_addr().unwrap().port();
    drop(probe);

    let srv_src = format!(
        r#"
import "stdlib/http"

define main:
    set server to start_server({port})
    if server == 0:
        return 2
    display "READY"
    # Intentionally do NOT receive from server so pending queue fills up to 64
    ep_sleep_ms(3000)
    return 0
"#,
        port = port
    );
    let srv_bin = compile_ep_program(tmp.path(), "http_cap_srv", &srv_src);
    let mut child = Command::new(&srv_bin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    // Wait until server starts accepting connections
    let start = Instant::now();
    let mut streams = Vec::new();
    let mut connected_first = false;
    while start.elapsed() < Duration::from_secs(3) {
        if let Ok(s) = TcpStream::connect(("127.0.0.1", port)) {
            streams.push(s);
            connected_first = true;
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(connected_first, "HTTP cap test server never started listening");

    // Submit 64 valid requests first (fill pending queue to 64)
    for idx in 0..64 {
        let mut s = if idx == 0 {
            streams.remove(0)
        } else {
            TcpStream::connect(("127.0.0.1", port)).expect("connect 1..64")
        };
        s.write_all(b"GET /ok HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        streams.push(s);
    }

    // Give handlers time to parse and enqueue all 64
    thread::sleep(Duration::from_millis(300));

    // 65th request must be rejected (socket closed with EOF or ECONNRESET) without blocking!
    let mut extra = TcpStream::connect(("127.0.0.1", port)).expect("connect 65th");
    extra
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let _ = extra.write_all(b"GET /overflow HTTP/1.1\r\nHost: localhost\r\n\r\n");
    let mut buf = [0u8; 64];
    match extra.read(&mut buf) {
        Ok(0) => {} // Clean EOF: server closed rejected socket
        Err(e)
            if e.kind() == std::io::ErrorKind::ConnectionReset
                || e.kind() == std::io::ErrorKind::BrokenPipe => {}
        other => panic!("expected 65th pending request to be closed (EOF/ECONNRESET), got {:?}", other),
    }

    drop(streams);
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn static_server_confines_symlinks_caps_12mib_sparse_and_escapes_logs() {
    let tmp = TempDir::new("static_sec");
    let root = tmp.path().join("site");
    let sibling = tmp.path().join("site_secret");
    fs::create_dir_all(root.join("sub")).unwrap();
    fs::create_dir_all(&sibling).unwrap();

    fs::write(root.join("hello.txt"), "ok-file").unwrap();
    fs::write(root.join("sub/index.html"), "ok-index").unwrap();
    fs::write(sibling.join("leak.txt"), "TOP-SECRET").unwrap();

    // In-root symlink (valid, stays inside root)
    symlink(root.join("hello.txt"), root.join("in_root_link.txt")).unwrap();
    // Outside symlink (escape attempt -> 404)
    symlink(sibling.join("leak.txt"), root.join("outside_link.txt")).unwrap();
    // 12 MiB sparse file (exceeds 10 MiB cap -> 404)
    let sparse = fs::File::create(root.join("big_sparse.bin")).unwrap();
    sparse.set_len(12 * 1024 * 1024).unwrap();
    drop(sparse);

    // 1. Direct C-level TOCTOU check: openat(O_NOFOLLOW) rejects a symlink directly under root_fd
    //    AND 12 MiB sparse file returns 0 AND ep_log_escape escapes control chars.
    let c_body = format!(
        r#"
int main(int argc, char** argv) {{
    init_ep_args(argc, argv);
    long long rfd = ep_static_open_root((long long)"{root}");
    if (rfd < 0) return 2;

    long long ok_file = ep_static_read_file(rfd, (long long)"hello.txt");
    if (!ok_file || strcmp((const char*)ok_file, "ok-file") != 0) return 3;
    if (!ep_gc_find((void*)ok_file)) return 4;

    /* Direct symlink path must be rejected by O_NOFOLLOW (defeats TOCTOU swap after realpath) */
    if (ep_static_read_file(rfd, (long long)"outside_link.txt") != 0) return 5;
    if (ep_static_read_file(rfd, (long long)"in_root_link.txt") != 0) return 6;

    /* 12 MiB sparse file must be rejected before reading */
    if (ep_static_read_file(rfd, (long long)"big_sparse.bin") != 0) return 7;

    /* Traversal & directory must be rejected */
    if (ep_static_read_file(rfd, (long long)"../site_secret/leak.txt") != 0) return 8;
    if (ep_static_read_file(rfd, (long long)"sub") != 0) return 9;
    if (ep_static_is_dir(rfd, (long long)"sub") != 1) return 10;

    ep_static_close_root(rfd);

    /* Log escaping: control chars (<0x20 and 0x7f) must be hex-escaped */
    long long esc = ep_log_escape((long long)"GET /a\r\nFAKE\x1b[31m\x7f");
    const char* es = (const char*)esc;
    if (!es || strcmp(es, "GET /a\\x0d\\x0aFAKE\\x1b[31m\\x7f") != 0) {{
        fprintf(stderr, "bad escape: %s\n", es ? es : "(null)");
        return 11;
    }}
    if (!ep_gc_find((void*)esc)) return 12;
    return 0;
}}
"#,
        root = root.display()
    );
    let c_bin = compile_c_harness(tmp.path(), "static_c_sec", &c_body, true);
    let out = Command::new(&c_bin)
        .env("ASAN_OPTIONS", "detect_leaks=0")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "static C confinement test failed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );

    // 2. End-to-end stdlib/static_server.ep check over loopback HTTP
    let probe = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = probe.local_addr().unwrap().port();
    drop(probe);

    let ep_src = format!(
        r#"
import "stdlib/static_server"

define main:
    # Verify is_path_within_root handles sibling-prefix paths and symlinks safely
    if is_path_within_root("{root}" and "{sibling}/leak.txt") != 0:
        return 9
    if is_path_within_root("{root}" and "{root}/in_root_link.txt") != 1:
        return 10
    if is_path_within_root("{root}" and "{root}/outside_link.txt") != 0:
        return 11
    set root_fd to ep_static_open_root("{root}")
    set server to start_server({port})
    set served to 0
    repeat while served < 6:
        set request to receive from server
        set client_fd to get_list(request and 0)
        set req_str to get_list(request and 1)
        set ok to serve_static_request(root_fd and "{root}" and client_fd and req_str)
        set served to served + 1
    set ok to ep_static_close_root(root_fd)
    return 0
"#,
        root = root.display(),
        sibling = sibling.display(),
        port = port
    );
    let srv_bin = compile_ep_program(tmp.path(), "static_srv_e2e", &ep_src);
    let child = Command::new(&srv_bin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    // Wait for listener by polling connect until we send the first request
    let http_get = |path: &str| -> String {
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut s = loop {
            match TcpStream::connect(("127.0.0.1", port)) {
                Ok(stream) => break stream,
                Err(e) => {
                    if Instant::now() >= deadline {
                        panic!("connect static srv failed: {}", e);
                    }
                    thread::sleep(Duration::from_millis(20));
                }
            }
        };
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let req = format!("GET {} HTTP/1.1\r\nHost: localhost\r\n\r\n", path);
        s.write_all(req.as_bytes()).unwrap();
        let mut resp = String::new();
        let _ = s.read_to_string(&mut resp);
        resp
    };

    let r_ok = http_get("/hello.txt");
    assert!(r_ok.contains("200 OK") && r_ok.ends_with("ok-file"), "in-root file failed: {}", r_ok);

    let r_in_link = http_get("/in_root_link.txt");
    assert!(r_in_link.contains("200 OK") && r_in_link.ends_with("ok-file"), "in-root symlink failed: {}", r_in_link);

    let r_dir = http_get("/sub");
    assert!(r_dir.contains("200 OK") && r_dir.ends_with("ok-index"), "directory index failed: {}", r_dir);

    let r_out_link = http_get("/outside_link.txt");
    assert!(r_out_link.contains("404") && !r_out_link.contains("TOP-SECRET"), "outside symlink escaped: {}", r_out_link);

    let r_big = http_get("/big_sparse.bin");
    assert!(r_big.contains("404"), "12 MiB sparse file must return 404: {}", r_big);

    // Send a request containing an ANSI escape byte (\x1b) and confirm log output escapes it
    let _ = http_get("/hello.txt?\x1b[31mINJECT");

    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "static_srv_e2e exited non-zero: status={:?} stderr={}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !stdout.contains('\x1b'),
        "raw ESC byte leaked into static server logs: {:?}",
        stdout
    );
    assert!(
        stdout.contains("\\x1b[31mINJECT"),
        "expected escaped control sequence in logs, got: {:?}",
        stdout
    );
}

#[test]
fn glob_match_is_bounded_for_adversarial_patterns() {
    let tmp = TempDir::new("glob_dp");
    let ep_src = r#"
import "stdlib/regex"

define main:
    if simple_match("*.ep" and "main.ep") != 1:
        return 2
    if simple_match("a?c" and "abc") != 1:
        return 3
    if simple_match("a?c" and "abbc") != 0:
        return 4
    if simple_match("a*b*c" and "axxxbyyyc") != 1:
        return 5
    if simple_match("" and "") != 1:
        return 6
    if simple_match("*" and "") != 1:
        return 7
    if simple_match("a*a*a*a*a*a*a*a*a*a*a*a*a*a*a*a*a*a*a*b" and "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaac") != 0:
        return 8
    return 0
"#;
    let bin = compile_ep_program(tmp.path(), "glob_dp_test", ep_src);
    let t0 = Instant::now();
    let out = Command::new(&bin).output().unwrap();
    let elapsed = t0.elapsed();
    assert!(
        out.status.success(),
        "glob_dp_test failed: status={:?} stderr={}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "adversarial glob took too long: {:?}",
        elapsed
    );
}

#[test]
fn checked_file_readers_and_gc_ownership_of_runtime_strings() {
    let tmp = TempDir::new("file_gc");
    let sample_file = tmp.path().join("sample.txt");
    fs::write(&sample_file, "hello-world").unwrap();

    let c_body = format!(
        r#"
int main(int argc, char** argv) {{
    init_ep_args(argc, argv);

    /* Checked file readers on normal file */
    char* r1 = read_file_content("{file}");
    if (!r1 || strcmp(r1, "hello-world") != 0 || !ep_gc_find(r1)) return 2;
    long long r2 = ep_read_file((long long)"{file}");
    if (!r2 || strcmp((const char*)r2, "hello-world") != 0 || !ep_gc_find((void*)r2)) return 3;
    long long r3 = file_read((long long)"{file}");
    if (!r3 || strcmp((const char*)r3, "hello-world") != 0 || !ep_gc_find((void*)r3)) return 4;

    /* Non-seekable device (/dev/null or missing file) handled cleanly */
    char* r4 = read_file_content("{dir}/does_not_exist");
    if (!r4 || r4[0] != '\0') return 5;

    /* GC ownership for directory scans */
    long long d1 = fs_scan_dir((long long)"{dir}");
    if (length_list(d1) < 1) return 6;
    if (!ep_gc_find((void*)get_list(d1, 0))) return 7;
    long long d2 = ep_list_directory((long long)"{dir}");
    if (length_list(d2) < 1) return 8;
    if (!ep_gc_find((void*)get_list(d2, 0))) return 9;

    /* GC ownership for map_keys */
    long long m = create_map();
    map_insert(m, (long long)"alpha", 1);
    long long ks = map_keys(m);
    if (length_list(ks) != 1 || !ep_gc_find((void*)get_list(ks, 0))) return 10;

    /* GC ownership for regex results & list elements */
    long long rf = ep_regex_find((long long)"[0-9]+", (long long)"abc123def");
    if (strcmp((const char*)rf, "123") != 0 || !ep_gc_find((void*)rf)) return 11;
    long long rfa = ep_regex_find_all((long long)"[0-9]+", (long long)"a1b22c333");
    if (length_list(rfa) != 3) return 12;
    for (long long i = 0; i < 3; i++) {{
        if (!ep_gc_find((void*)get_list(rfa, i))) return 13;
    }}
    long long rr = ep_regex_replace((long long)"[0-9]+", (long long)"a123b", (long long)"X");
    if (strcmp((const char*)rr, "aXb") != 0 || !ep_gc_find((void*)rr)) return 14;
    long long rs = ep_regex_split((long long)",", (long long)"one,two,three");
    if (length_list(rs) != 3) return 15;
    for (long long i = 0; i < 3; i++) {{
        if (!ep_gc_find((void*)get_list(rs, i))) return 16;
    }}

    /* GC ownership for crypto & UUID strings */
    char* sh = ep_sha256("abc");
    if (strlen(sh) != 64 || !ep_gc_find(sh)) return 17;
    char* md = ep_md5("abc");
    if (strlen(md) != 32 || !ep_gc_find(md)) return 18;
    long long s1 = ep_sha1((long long)"abc");
    if (strlen((const char*)s1) == 0 || !ep_gc_find((void*)s1)) return 19;
    long long hm = ep_hmac_sha256((long long)"key", 3, (long long)"msg", 3);
    if (strlen((const char*)hm) != 64 || !ep_gc_find((void*)hm)) return 20;
    long long b64 = ep_base64_encode((long long)"hello");
    if (strcmp((const char*)b64, "aGVsbG8=") != 0 || !ep_gc_find((void*)b64)) return 21;
    long long uu = ep_uuid_v4();
    if (strlen((const char*)uu) != 36 || !ep_gc_find((void*)uu)) return 22;

    /* GC ownership for sqlite_list_callback rows */
    long long rows = create_list();
    char* cols[2] = {{ (char*)"c1", (char*)"c2" }};
    char* vals[2] = {{ (char*)"v1", NULL }};
    sqlite_list_callback((void*)rows, 2, vals, cols);
    if (length_list(rows) != 1) return 23;
    long long row0 = get_list(rows, 0);
    if (length_list(row0) != 2) return 24;
    if (!ep_gc_find((void*)get_list(row0, 0))) return 25;
    if (!ep_gc_find((void*)get_list(row0, 1))) return 26;

    return 0;
}}
"#,
        file = sample_file.display(),
        dir = tmp.path().display()
    );
    let bin = compile_c_harness(tmp.path(), "file_gc_test", &c_body, true);
    let out = Command::new(&bin)
        .env("ASAN_OPTIONS", "detect_leaks=0")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "checked file readers / GC ownership test failed: status={:?} stderr={}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn integer_display_does_not_dereference_unmapped_address() {
    let tmp = TempDir::new("int_probe");
    let ep_src = r#"
define main:
    set big to 50005000
    display big
    display ep_auto_to_string(big)
    return 0
"#;
    let bin = compile_ep_program(tmp.path(), "int_probe", ep_src);
    let out = Command::new(&bin).output().unwrap();
    assert!(
        out.status.success(),
        "integer display crashed: status={:?} stderr={}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(stdout.trim(), "50005000\n50005000");
}
