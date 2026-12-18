//! Cross-platform single-instance IPC, file locks, PID liveness checks, and `/health` probe.
//! Uses `SO_PEERCRED` Unix domain sockets on Unix (`Linux` / `macOS`) and private loopback TCP
//! `<name>.port` on Windows, matching `pet.py` and `speech/pet_window.py`.

#![forbid(unsafe_code)]

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
#[cfg(any(windows, all(unix, not(target_os = "linux"))))]
use std::process::Command;
use std::time::{Duration, Instant};

use url::Url;

#[cfg(unix)]
const SUN_PATH_MAX: usize = 96;

/// Initial toggle state handed from the web page / CLI to the desktop pet window.
#[derive(Debug, Clone, Copy, Default)]
pub struct HandoverState {
    pub power: bool,
    pub mic: bool,
    pub camera: bool,
    pub voice_output: Option<bool>,
}

/// Pure-Rust FIPS 180-4 SHA-1 hex digest (matching Python `hashlib.sha1` for `instance_name`).
pub fn sha1_hex(input: &[u8]) -> String {
    let mut msg = input.to_vec();
    let bit_len = (input.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    let mut h: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[4 * i],
                chunk[4 * i + 1],
                chunk[4 * i + 2],
                chunk[4 * i + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDCu32),
                _ => (b ^ c ^ d, 0xCA62_C1D6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    h.iter().map(|v| format!("{v:08x}")).collect()
}

/// Stable pet instance name (`openamika-pet-<sha1[:16]>`) for an OpenAmika folder.
pub fn instance_name(root: &Path) -> String {
    let resolved = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let key = resolved.to_string_lossy();
    let digest = sha1_hex(key.as_bytes());
    format!("openamika-pet-{}", &digest[..16])
}

/// IPC folder matching `pet.py::ipc_folder`: `$XDG_RUNTIME_DIR/openamika` on Unix or `<root>/logs/pet-window/ipc`.
pub fn ipc_folder(root: &Path, xdg_runtime_dir: Option<&str>) -> PathBuf {
    if let Some(runtime) = xdg_runtime_dir {
        let p = Path::new(runtime);
        if p.is_absolute() {
            return p.join("openamika");
        }
    }
    root.join("logs").join("pet-window").join("ipc")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnockVerdict {
    Open,
    Gone,
    Unknown,
}

#[cfg(unix)]
mod imp {
    use super::*;
    use std::fs::{File, OpenOptions};
    #[cfg(target_os = "linux")]
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};

    use rustix::fs::FlockOperation;
    #[cfg(target_os = "linux")]
    use rustix::fs::{Mode, OFlags};

    fn current_uid() -> u32 {
        rustix::process::getuid().as_raw()
    }

    pub fn is_private_dir(folder: &Path) -> bool {
        let Ok(meta) = fs::symlink_metadata(folder) else {
            return false;
        };
        meta.file_type().is_dir() && meta.uid() == current_uid() && (meta.mode() & 0o077) == 0
    }

    fn ensure_private_dir(folder: &Path) -> Result<(), String> {
        if let Some(parent) = folder.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
        }
        match fs::create_dir(folder) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(format!("failed to create {}: {err}", folder.display())),
        }
        if !is_private_dir(folder) {
            fs::set_permissions(folder, fs::Permissions::from_mode(0o700))
                .map_err(|e| format!("failed to chmod 0700 {}: {e}", folder.display()))?;
        }
        if !is_private_dir(folder) {
            return Err(format!("IPC folder {} is not private", folder.display()));
        }
        Ok(())
    }

    fn with_short_unix_path<T>(
        path: &Path,
        f: impl FnOnce(&Path) -> std::io::Result<T>,
    ) -> std::io::Result<T> {
        let raw = path.as_os_str().as_encoded_bytes();
        if raw.len() <= SUN_PATH_MAX {
            return f(path);
        }
        #[cfg(target_os = "linux")]
        {
            let parent = path.parent().unwrap_or_else(|| Path::new("/"));
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("pet.sock");
            let dir_fd = rustix::fs::openat(
                rustix::fs::CWD,
                parent,
                OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|e| std::io::Error::from_raw_os_error(e.raw_os_error()))?;
            let proc_path = PathBuf::from(format!("/proc/self/fd/{}/{name}", dir_fd.as_raw_fd()));
            f(&proc_path)
        }
        #[cfg(not(target_os = "linux"))]
        {
            use std::sync::atomic::{AtomicUsize, Ordering};
            use std::sync::{Mutex, OnceLock};

            struct RemoveLinkOnDrop(PathBuf);
            impl Drop for RemoveLinkOnDrop {
                fn drop(&mut self) {
                    let _ = fs::remove_file(&self.0);
                }
            }
            struct ResetDirOnDrop(PathBuf);
            impl Drop for ResetDirOnDrop {
                fn drop(&mut self) {
                    let _ = std::env::set_current_dir(&self.0);
                }
            }

            static SEQ: AtomicUsize = AtomicUsize::new(0);
            static CWD_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

            let parent = path.parent().unwrap_or_else(|| Path::new("/"));
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("pet.sock");
            let tmp_root = Path::new("/tmp");
            if tmp_root.is_dir() {
                let link = tmp_root.join(format!(
                    ".oam-{}-{}",
                    std::process::id(),
                    SEQ.fetch_add(1, Ordering::Relaxed)
                ));
                let _ = fs::remove_file(&link);
                if std::os::unix::fs::symlink(parent, &link).is_ok() {
                    let _guard = RemoveLinkOnDrop(link.clone());
                    let short_path = link.join(name);
                    if short_path.as_os_str().as_encoded_bytes().len() <= SUN_PATH_MAX {
                        return f(&short_path);
                    }
                }
            }
            let _lock = CWD_LOCK
                .get_or_init(|| Mutex::new(()))
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let prev = std::env::current_dir()?;
            let _reset = ResetDirOnDrop(prev);
            std::env::set_current_dir(parent)?;
            f(Path::new(name))
        }
    }

    fn peer_same_uid(stream: &UnixStream) -> bool {
        #[cfg(target_os = "linux")]
        {
            rustix::net::sockopt::socket_peercred(stream)
                .is_ok_and(|c| c.uid.as_raw() == current_uid())
        }
        #[cfg(all(unix, not(target_os = "linux")))]
        {
            let _ = stream;
            true
        }
    }

    pub fn knock(
        folder: &Path,
        socket_name: &str,
        timeout: Duration,
    ) -> (KnockVerdict, Option<UnixStream>) {
        if !is_private_dir(folder) {
            return (KnockVerdict::Gone, None);
        }
        let sock_path = folder.join(format!("{socket_name}.sock"));
        let stream = match with_short_unix_path(&sock_path, |p| UnixStream::connect(p)) {
            Ok(s) => s,
            Err(err) => {
                let gone = matches!(
                    err.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                );
                return (
                    if gone {
                        KnockVerdict::Gone
                    } else {
                        KnockVerdict::Unknown
                    },
                    None,
                );
            }
        };
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(timeout));
        if !peer_same_uid(&stream) {
            return (KnockVerdict::Gone, None);
        }
        (KnockVerdict::Open, Some(stream))
    }

    pub fn is_running(root: &Path, name: &str) -> bool {
        let xdg = std::env::var("XDG_RUNTIME_DIR").ok();
        let folder = ipc_folder(root, xdg.as_deref());
        let (verdict, _stream) = knock(&folder, name, Duration::from_millis(200));
        verdict != KnockVerdict::Gone
    }

    pub fn request_close(root: &Path, name: &str, wait: Duration) -> Result<bool, String> {
        let xdg = std::env::var("XDG_RUNTIME_DIR").ok();
        let folder = ipc_folder(root, xdg.as_deref());
        let (verdict, stream) = knock(&folder, name, Duration::from_secs(1));
        if verdict == KnockVerdict::Gone {
            return Ok(false);
        }
        if let Some(mut conn) = stream {
            let _ = conn.write_all(b"close");
            let _ = conn.flush();
        }
        let deadline = Instant::now() + wait;
        while Instant::now() < deadline {
            if !is_running(root, name) {
                return Ok(true);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err("Her window did not close. Close it manually.".into())
    }

    pub struct InstanceGuard {
        folder: PathBuf,
        name: String,
        _lock_file: File,
        pub main_listener: UnixListener,
        ready_listener: Option<UnixListener>,
    }

    impl InstanceGuard {
        pub fn folder(&self) -> &Path {
            &self.folder
        }

        pub fn claim(root: &Path, name: &str) -> Result<Option<Self>, String> {
            let xdg = std::env::var("XDG_RUNTIME_DIR").ok();
            Self::claim_in(ipc_folder(root, xdg.as_deref()), name)
        }

        pub fn claim_in(folder: PathBuf, name: &str) -> Result<Option<Self>, String> {
            ensure_private_dir(&folder)?;
            let lock_path = folder.join(format!("{name}.lock"));
            let lock_file = OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .truncate(false)
                .open(&lock_path)
                .map_err(|e| format!("failed to open {}: {e}", lock_path.display()))?;
            let _ = fs::set_permissions(&lock_path, fs::Permissions::from_mode(0o600));
            if rustix::fs::flock(&lock_file, FlockOperation::NonBlockingLockExclusive).is_err() {
                return Ok(None);
            }
            let main_sock = folder.join(format!("{name}.sock"));
            let ready_sock = folder.join(format!("{name}-ready.sock"));
            let _ = fs::remove_file(&main_sock);
            let _ = fs::remove_file(&ready_sock);

            let main_listener = with_short_unix_path(&main_sock, |p| UnixListener::bind(p))
                .map_err(|e| format!("failed to bind {}: {e}", main_sock.display()))?;
            let _ = fs::set_permissions(&main_sock, fs::Permissions::from_mode(0o600));
            let _ = main_listener.set_nonblocking(true);

            Ok(Some(Self {
                folder,
                name: name.to_string(),
                _lock_file: lock_file,
                main_listener,
                ready_listener: None,
            }))
        }

        pub fn mark_ready(&mut self) -> Result<(), String> {
            if self.ready_listener.is_some() {
                return Ok(());
            }
            let ready_sock = self.folder.join(format!("{}-ready.sock", self.name));
            let _ = fs::remove_file(&ready_sock);
            let listener = with_short_unix_path(&ready_sock, |p| UnixListener::bind(p))
                .map_err(|e| format!("failed to bind {}: {e}", ready_sock.display()))?;
            let _ = fs::set_permissions(&ready_sock, fs::Permissions::from_mode(0o600));
            let _ = listener.set_nonblocking(true);
            self.ready_listener = Some(listener);
            Ok(())
        }

        pub fn poll_close_command(&self) -> bool {
            while let Ok((mut conn, _)) = self.main_listener.accept() {
                if !peer_same_uid(&conn) {
                    continue;
                }
                let _ = conn.set_read_timeout(Some(Duration::from_millis(100)));
                let mut buf = [0u8; 32];
                if let Ok(n) = conn.read(&mut buf)
                    && std::str::from_utf8(&buf[..n])
                        .is_ok_and(|s| s.trim().eq_ignore_ascii_case("close"))
                {
                    return true;
                }
            }
            if let Some(ref ready) = self.ready_listener {
                while ready.accept().is_ok() {}
            }
            false
        }
    }

    impl Drop for InstanceGuard {
        fn drop(&mut self) {
            let _ = fs::remove_file(self.folder.join(format!("{}-ready.sock", self.name)));
            let _ = fs::remove_file(self.folder.join(format!("{}.sock", self.name)));
        }
    }
}

#[cfg(not(unix))]
mod imp {
    use super::*;
    use std::net::{SocketAddr, TcpListener};

    pub fn is_private_dir(folder: &Path) -> bool {
        folder.is_dir()
    }

    pub fn knock(
        folder: &Path,
        socket_name: &str,
        timeout: Duration,
    ) -> (KnockVerdict, Option<TcpStream>) {
        let port_path = folder.join(format!("{socket_name}.port"));
        let Ok(raw) = fs::read_to_string(&port_path) else {
            return (KnockVerdict::Gone, None);
        };
        let Ok(port) = raw.trim().parse::<u16>() else {
            return (KnockVerdict::Gone, None);
        };
        let addr: SocketAddr = ([127, 0, 0, 1], port).into();
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(stream) => {
                let _ = stream.set_read_timeout(Some(timeout));
                let _ = stream.set_write_timeout(Some(timeout));
                (KnockVerdict::Open, Some(stream))
            }
            Err(_) => (KnockVerdict::Gone, None),
        }
    }

    pub fn is_running(root: &Path, name: &str) -> bool {
        let folder = ipc_folder(root, None);
        let (verdict, _) = knock(&folder, name, Duration::from_millis(200));
        verdict != KnockVerdict::Gone
    }

    pub fn request_close(root: &Path, name: &str, wait: Duration) -> Result<bool, String> {
        let folder = ipc_folder(root, None);
        let (verdict, stream) = knock(&folder, name, Duration::from_secs(1));
        if verdict == KnockVerdict::Gone {
            return Ok(false);
        }
        if let Some(mut conn) = stream {
            let _ = conn.write_all(b"close");
            let _ = conn.flush();
        }
        let deadline = Instant::now() + wait;
        while Instant::now() < deadline {
            if !is_running(root, name) {
                return Ok(true);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err("Her window did not close. Close it manually.".into())
    }

    pub struct InstanceGuard {
        folder: PathBuf,
        name: String,
        main_listener: TcpListener,
        ready_listener: Option<TcpListener>,
    }

    impl InstanceGuard {
        pub fn folder(&self) -> &Path {
            &self.folder
        }

        pub fn claim(root: &Path, name: &str) -> Result<Option<Self>, String> {
            Self::claim_in(ipc_folder(root, None), name)
        }

        pub fn claim_in(folder: PathBuf, name: &str) -> Result<Option<Self>, String> {
            fs::create_dir_all(&folder)
                .map_err(|e| format!("failed to create {}: {e}", folder.display()))?;
            if knock(&folder, name, Duration::from_millis(150)).0 == KnockVerdict::Open {
                return Ok(None);
            }
            let listener = TcpListener::bind(("127.0.0.1", 0))
                .map_err(|e| format!("failed to bind loopback IPC: {e}"))?;
            let port = listener
                .local_addr()
                .map_err(|e| format!("failed to read IPC port: {e}"))?
                .port();
            let _ = listener.set_nonblocking(true);
            let port_path = folder.join(format!("{name}.port"));
            fs::write(&port_path, port.to_string())
                .map_err(|e| format!("failed to write {}: {e}", port_path.display()))?;
            let _ = fs::remove_file(folder.join(format!("{name}-ready.port")));
            Ok(Some(Self {
                folder,
                name: name.to_string(),
                main_listener: listener,
                ready_listener: None,
            }))
        }

        pub fn mark_ready(&mut self) -> Result<(), String> {
            if self.ready_listener.is_some() {
                return Ok(());
            }
            let listener = TcpListener::bind(("127.0.0.1", 0))
                .map_err(|e| format!("failed to bind ready IPC: {e}"))?;
            let port = listener
                .local_addr()
                .map_err(|e| format!("failed to read ready port: {e}"))?
                .port();
            let _ = listener.set_nonblocking(true);
            let ready_path = self.folder.join(format!("{}-ready.port", self.name));
            fs::write(&ready_path, port.to_string())
                .map_err(|e| format!("failed to write {}: {e}", ready_path.display()))?;
            self.ready_listener = Some(listener);
            Ok(())
        }

        pub fn poll_close_command(&self) -> bool {
            while let Ok((mut conn, _)) = self.main_listener.accept() {
                let _ = conn.set_read_timeout(Some(Duration::from_millis(100)));
                let mut buf = [0u8; 32];
                if let Ok(n) = conn.read(&mut buf)
                    && std::str::from_utf8(&buf[..n])
                        .is_ok_and(|s| s.trim().eq_ignore_ascii_case("close"))
                {
                    return true;
                }
            }
            if let Some(ref ready) = self.ready_listener {
                while ready.accept().is_ok() {}
            }
            false
        }
    }

    impl Drop for InstanceGuard {
        fn drop(&mut self) {
            let _ = fs::remove_file(self.folder.join(format!("{}-ready.port", self.name)));
            let _ = fs::remove_file(self.folder.join(format!("{}.port", self.name)));
        }
    }
}

pub use imp::{InstanceGuard, is_private_dir, is_running, knock, request_close};

/// Read `(state, starttime_jiffies)` from `/proc/<pid>/stat` on Linux.
#[cfg(target_os = "linux")]
pub fn proc_stat(pid: u32) -> Option<(u8, u64)> {
    let raw = fs::read(format!("/proc/{pid}/stat")).ok()?;
    let rparen = raw.iter().rposition(|&b| b == b')')?;
    let after = std::str::from_utf8(raw.get(rparen + 2..)?).ok()?;
    let mut parts = after.split_whitespace();
    let state = parts.next()?.as_bytes().first().copied()?;
    let starttime: u64 = parts.nth(18)?.parse().ok()?;
    Some((state, starttime))
}

#[cfg(not(target_os = "linux"))]
pub fn proc_stat(_pid: u32) -> Option<(u8, u64)> {
    None
}

/// True while `pid` (with matching start time on Linux) is alive and not a zombie.
pub fn pid_alive(pid: u32, expected_start: Option<u64>) -> bool {
    #[cfg(target_os = "linux")]
    {
        let Some((state, start)) = proc_stat(pid) else {
            return false;
        };
        if state == b'Z' {
            return false;
        }
        expected_start.is_none_or(|exp| exp == start)
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        let _ = expected_start;
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .is_ok_and(|s| s.success())
    }
    #[cfg(windows)]
    {
        let _ = expected_start;
        let filter = format!("PID eq {pid}");
        Command::new("tasklist")
            .args(["/FI", &filter, "/NH"])
            .output()
            .is_ok_and(|o| {
                o.status.success() && String::from_utf8_lossy(&o.stdout).contains(&pid.to_string())
            })
    }
}

/// Lightweight HTTP `/health` check matching `pet.py::reachable` (`127.0.0.1` first for `localhost`).
pub fn reachable(base: &str, timeout: Duration) -> bool {
    let Ok(parsed) = Url::parse(base) else {
        return false;
    };
    if parsed.scheme() != "http" {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let port = parsed.port_or_known_default().unwrap_or(80);
    let prefix = parsed.path().trim_end_matches('/');
    let health_path = format!("{prefix}/health");
    let mut candidates = Vec::new();
    if host.eq_ignore_ascii_case("localhost") {
        candidates.push(("127.0.0.1", port));
    }
    candidates.push((host, port));

    for (target_host, target_port) in candidates {
        let Ok(addrs) = (target_host, target_port).to_socket_addrs() else {
            continue;
        };
        for addr in addrs {
            if let Ok(mut stream) = TcpStream::connect_timeout(&addr, timeout) {
                let _ = stream.set_read_timeout(Some(timeout));
                let _ = stream.set_write_timeout(Some(timeout));
                let req = format!(
                    "GET {health_path} HTTP/1.0\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n"
                );
                if stream.write_all(req.as_bytes()).is_ok() {
                    let mut buf = [0u8; 64];
                    if let Ok(n) = stream.read(&mut buf)
                        && let Ok(head) = std::str::from_utf8(&buf[..n])
                        && head.starts_with("HTTP/")
                        && head.split_whitespace().nth(1) == Some("200")
                    {
                        return true;
                    }
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha1_and_instance_name_and_ipc_folder() {
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        let name = instance_name(Path::new("/tmp"));
        assert!(name.starts_with("openamika-pet-"));
        assert_eq!(name.len(), "openamika-pet-".len() + 16);

        #[cfg(unix)]
        {
            assert_eq!(
                ipc_folder(Path::new("/app"), Some("/run/user/1000")),
                PathBuf::from("/run/user/1000/openamika")
            );
            assert_eq!(
                ipc_folder(Path::new("/app"), Some("relative")),
                PathBuf::from("/app/logs/pet-window/ipc")
            );
        }
        #[cfg(windows)]
        {
            assert_eq!(
                ipc_folder(Path::new(r"C:\app"), Some(r"C:\run\user\1000")),
                PathBuf::from(r"C:\run\user\1000\openamika")
            );
            assert_eq!(
                ipc_folder(Path::new(r"C:\app"), Some("relative")),
                PathBuf::from(r"C:\app\logs\pet-window\ipc")
            );
        }
    }

    #[test]
    fn claim_ready_and_close_roundtrip() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let long_base = tmp
            .path()
            .join("a_very_long_directory_name_exceeding_unix_sun_path_max_bytes_for_proc_self_fd_test_padding");
        let name = instance_name(tmp.path());
        let folder = ipc_folder(&long_base, None);

        assert_eq!(
            knock(&folder, &name, Duration::from_millis(200)).0,
            KnockVerdict::Gone
        );
        let mut guard = InstanceGuard::claim_in(folder.clone(), &name)
            .expect("claim")
            .expect("first lock succeeds");
        assert!(
            InstanceGuard::claim_in(folder.clone(), &name)
                .expect("second")
                .is_none()
        );

        guard.mark_ready().expect("ready socket");
        let (verdict, stream) = knock(&folder, &format!("{name}-ready"), Duration::from_secs(1));
        assert_eq!(verdict, KnockVerdict::Open);
        drop(stream);

        let (v2, conn) = knock(&folder, &name, Duration::from_secs(1));
        assert_eq!(v2, KnockVerdict::Open);
        let mut conn = conn.expect("stream");
        conn.write_all(b"close").expect("send close");
        drop(conn);
        assert!(guard.poll_close_command());
    }
}
