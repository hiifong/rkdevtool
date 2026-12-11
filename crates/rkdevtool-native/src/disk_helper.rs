//! Short-lived privileged disk worker. No daemon, HTTP endpoint, or root GUI.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use hmac::{Hmac, Mac};
use rkdevtool_core::CancellationToken;
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::disk::{self, DiskEvent, DiskPlan, PhysicalDisk, ProgressSink};
use crate::{NativeError, Result};

const WORKER_ARG: &str = "--internal-disk-helper";
const MAX_MESSAGE: u64 = 256 * 1024;

#[derive(Serialize, Deserialize)]
struct Request {
    path: PathBuf,
    disk: PhysicalDisk,
    hash: [u8; 32],
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Reply {
    Progress { event: DiskEvent },
    Finished { result: Result<()> },
}

#[derive(Serialize, Deserialize)]
struct Hello {
    nonce: String,
    proof: Vec<u8>,
}
fn valid_nonce(nonce: &str) -> bool {
    nonce.len() == 64 && nonce.bytes().all(|v| v.is_ascii_hexdigit())
}
fn authenticator(token: &str, role: &[u8], server: &str, client: &str) -> Hmac<Sha256> {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(token.as_bytes()).expect("HMAC accepts a key of any length");
    mac.update(role);
    mac.update(server.as_bytes());
    mac.update(client.as_bytes());
    mac
}
fn verify_proof(token: &str, role: &[u8], server: &str, client: &str, proof: &[u8]) -> Result<()> {
    if !valid_nonce(server) || !valid_nonce(client) {
        return Err(NativeError::invalid("Invalid disk worker handshake"));
    }
    authenticator(token, role, server, client)
        .verify_slice(proof)
        .map_err(|_| NativeError::new("disk_helper", "Disk worker authentication failed"))
}

#[cfg(unix)]
pub(crate) fn is_privileged() -> bool {
    // SAFETY: geteuid has no arguments or memory preconditions.
    unsafe { libc::geteuid() == 0 }
}
#[cfg(not(unix))]
pub(crate) fn is_privileged() -> bool {
    false
}

fn send(stream: &mut TcpStream, value: &impl Serialize) -> Result<()> {
    serde_json::to_writer(&mut *stream, value)
        .map_err(|e| NativeError::new("disk_helper", e.to_string()))?;
    stream.write_all(b"\n")?;
    stream.flush()?;
    Ok(())
}
fn receive<T: serde::de::DeserializeOwned>(reader: &mut impl BufRead) -> Result<T> {
    let mut line = String::new();
    let count = reader.take(MAX_MESSAGE + 1).read_line(&mut line)?;
    if count == 0 || count as u64 > MAX_MESSAGE || !line.ends_with('\n') {
        return Err(NativeError::new(
            "disk_helper",
            "Invalid or closed disk worker channel",
        ));
    }
    serde_json::from_str(&line).map_err(|e| NativeError::new("disk_helper", e.to_string()))
}

fn authenticate_worker(mut connection: TcpStream, token: &str) -> Result<TcpStream> {
    // Darwin accepts inherit O_NONBLOCK from the listener. Timeouts do not
    // clear it: reading Hello would otherwise fail immediately with WouldBlock
    // and disconnect the worker before it can finish the handshake.
    connection.set_nonblocking(false)?;
    connection.set_read_timeout(Some(Duration::from_secs(1)))?;
    connection.set_write_timeout(Some(Duration::from_secs(1)))?;
    let challenge = disk::random_token()?;
    send(&mut connection, &challenge)?;
    let hello: Hello = receive(&mut BufReader::new(connection.try_clone()?))?;
    verify_proof(token, b"child", &challenge, &hello.nonce, &hello.proof)?;
    let proof = authenticator(token, b"parent", &challenge, &hello.nonce)
        .finalize()
        .into_bytes()
        .to_vec();
    send(&mut connection, &proof)?;
    Ok(connection)
}

/// Called before constructing either the CLI parser or Tauri runtime.
pub fn run_disk_helper() -> Option<Result<()>> {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new(WORKER_ARG)) {
        return None;
    }
    Some((|| {
        let address: SocketAddr = args
            .next()
            .and_then(|v| v.into_string().ok())
            .ok_or_else(|| NativeError::invalid("Missing disk worker address"))?
            .parse()
            .map_err(|_| NativeError::invalid("Invalid disk worker address"))?;
        let auth_path = PathBuf::from(
            args.next()
                .ok_or_else(|| NativeError::invalid("Missing disk worker authentication file"))?,
        );
        let metadata = std::fs::symlink_metadata(&auth_path)?;
        if !metadata.is_file() || metadata.len() != 64 {
            return Err(NativeError::invalid(
                "Invalid disk worker authentication file",
            ));
        }
        let token = std::fs::read_to_string(&auth_path)?;
        if !address.ip().is_loopback() || !valid_nonce(&token) || args.next().is_some() {
            return Err(NativeError::invalid("Invalid disk worker invocation"));
        }
        let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(10))?;
        stream.set_write_timeout(Some(Duration::from_secs(10)))?;
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        let mut reader = BufReader::new(stream.try_clone()?);
        let challenge: String = receive(&mut reader)?;
        if !valid_nonce(&challenge) {
            return Err(NativeError::invalid("Invalid disk worker challenge"));
        }
        let client = disk::random_token()?;
        let proof = authenticator(&token, b"child", &challenge, &client)
            .finalize()
            .into_bytes()
            .to_vec();
        send(
            &mut stream,
            &Hello {
                nonce: client.clone(),
                proof,
            },
        )?;
        let parent: Vec<u8> = receive(&mut reader)?;
        // Authenticate the parent before accepting its disk/source request. The
        // secret is never disclosed, even if a dead parent's port is rebound.
        verify_proof(&token, b"parent", &challenge, &client, &parent)?;
        let request: Request = receive(&mut reader)?;
        reader.get_ref().set_read_timeout(None)?;
        let cancel = CancellationToken::default();
        let cancellation = cancel.clone();
        // A disconnected parent cancels the write at its next chunk boundary.
        let listener = std::thread::spawn(move || {
            let mut line = String::new();
            let _ = reader.take(16).read_line(&mut line);
            cancellation.cancel();
        });
        let output = std::sync::Mutex::new(stream.try_clone()?);
        let progress_cancel = cancel.clone();
        let progress = move |event| {
            if let Ok(mut writer) = output.lock() {
                if send(&mut writer, &Reply::Progress { event }).is_err() {
                    progress_cancel.cancel();
                }
            }
        };
        let result = worker(request, &cancel, &progress);
        let sent = send(&mut stream, &Reply::Finished { result });
        let _ = stream.shutdown(Shutdown::Both);
        let _ = listener.join();
        sent
    })())
}

fn worker(request: Request, cancel: &CancellationToken, progress: &ProgressSink) -> Result<()> {
    let current = crate::disk_platform::list_disks()?
        .into_iter()
        .find(|disk| disk.id == request.disk.id)
        .ok_or_else(|| {
            NativeError::new(
                "target_changed",
                "Target disk disconnected before authorization",
            )
        })?;
    if current.identity != request.disk.identity
        || current.size != request.disk.size
        || current.block_size != request.disk.block_size
    {
        return Err(NativeError::new(
            "target_changed",
            "Target disk changed while requesting authorization",
        ));
    }
    if current.system || current.read_only {
        return Err(NativeError::invalid("Select a writable external disk"));
    }
    let plan = disk::prepare_path(&request.path, current, cancel, progress)?;
    if plan.source_hash != request.hash {
        return Err(NativeError::new(
            "source_changed",
            "Source image changed after preparation",
        ));
    }
    disk::write_physical(plan, cancel, progress)
}

struct Launcher {
    process: Child,
    diagnostic: tempfile::NamedTempFile,
}
impl Launcher {
    fn diagnostic(&self) -> String {
        self.diagnostic
            .reopen()
            .and_then(|file| {
                let mut bytes = Vec::new();
                file.take(8192).read_to_end(&mut bytes)?;
                Ok(String::from_utf8_lossy(&bytes).into_owned())
            })
            .unwrap_or_default()
            .trim()
            .to_owned()
    }
    fn failure(&self, status: std::process::ExitStatus) -> NativeError {
        launch_failure(status, &self.diagnostic())
    }
    fn channel_failure(&mut self, mut error: NativeError) -> NativeError {
        if error.code == "cancelled" {
            return error;
        }
        let status = self.process.try_wait().ok().flatten();
        let diagnostic = self.diagnostic();
        if !diagnostic.is_empty() {
            error.message = format!("{}: {diagnostic}", error.message);
        } else if let Some(status) = status {
            error.message = format!("{} ({status})", error.message);
        }
        error
    }
}
fn launch_failure(status: std::process::ExitStatus, diagnostic: &str) -> NativeError {
    if diagnostic.contains("(-128)") {
        NativeError::new(
            "disk_authorization_cancelled",
            "Administrator authorization was cancelled",
        )
    } else {
        NativeError::new(
            "disk_authorization",
            if diagnostic.is_empty() {
                format!("Disk worker exited before connecting ({status})")
            } else {
                format!("Disk worker failed to start ({status}): {diagnostic}")
            },
        )
    }
}
impl Drop for Launcher {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

pub(crate) fn flash_elevated(
    plan: &DiskPlan,
    cancel: &CancellationToken,
    progress: &ProgressSink,
) -> Result<()> {
    let server = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
    server.set_nonblocking(true)?;
    let address = server.local_addr()?;
    let token = disk::random_token()?;
    // The secret never appears in process arguments; the directory is private
    // to this user and the elevated child, and is removed when this call ends.
    let mut temporary = tempfile::Builder::new();
    temporary.prefix("rkdevtool-disk-auth-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temporary.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let auth = temporary.tempdir()?;
    let auth_path = auth.path().join("token");
    let mut auth_file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&auth_path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        auth_file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    auth_file.write_all(token.as_bytes())?;
    auth_file.sync_all()?;
    drop(auth_file);
    let executable = helper_executable(auth.path())?;
    disk::emit(
        progress,
        "authorize",
        0,
        None,
        "Waiting for administrator authorization to write the selected disk",
    );
    let diagnostic = tempfile::NamedTempFile::new_in(auth.path())?;
    let mut process = Launcher {
        process: launch(&executable, address, &auth_path, diagnostic.reopen()?)?,
        diagnostic,
    };
    let deadline = Instant::now() + Duration::from_secs(180);
    let mut stream = loop {
        disk::check_cancel(cancel)?;
        if Instant::now() >= deadline {
            return Err(NativeError::new(
                "disk_authorization",
                "Timed out waiting for administrator authorization",
            ));
        }
        if let Some(status) = process.process.try_wait()? {
            return Err(process.failure(status));
        }
        match server.accept() {
            Ok((connection, _)) => {
                if let Ok(connection) = authenticate_worker(connection, &token) {
                    break connection;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(50))
            }
            Err(error) => return Err(error.into()),
        }
    };
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    send(
        &mut stream,
        &Request {
            path: plan.source_path.clone(),
            disk: plan.disk.clone(),
            hash: plan.source_hash,
        },
    )?;
    stream.set_read_timeout(Some(Duration::from_millis(200)))?;
    let mut bytes = Vec::new();
    let mut buffer = [0; 4096];
    let mut cancellation_sent = false;
    let result = loop {
        if cancel.is_cancelled() && !cancellation_sent {
            stream.write_all(b"cancel\n")?;
            cancellation_sent = true;
        }
        match stream.read(&mut buffer) {
            Ok(0) => {
                break Err(process.channel_failure(NativeError::new(
                    "disk_helper",
                    "Disk worker disconnected; verify the disk before using it",
                )))
            }
            Ok(count) => bytes.extend_from_slice(&buffer[..count]),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) =>
            {
                continue
            }
            Err(error) => break Err(error.into()),
        }
        if bytes.len() as u64 > MAX_MESSAGE {
            break Err(NativeError::new(
                "disk_helper",
                "Disk worker message exceeds limit",
            ));
        }
        while let Some(end) = bytes.iter().position(|byte| *byte == b'\n') {
            let line: Vec<_> = bytes.drain(..=end).collect();
            match serde_json::from_slice::<Reply>(&line)
                .map_err(|e| NativeError::new("disk_helper", e.to_string()))?
            {
                Reply::Progress { event } => progress(event),
                Reply::Finished { result } => {
                    let _ = stream.shutdown(Shutdown::Both);
                    return result;
                }
            }
        }
    };
    let _ = stream.shutdown(Shutdown::Both);
    result
}

fn helper_executable(_temporary: &std::path::Path) -> Result<PathBuf> {
    let current = std::env::current_exe()?;
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;
        let appimage = std::env::var_os("APPDIR").is_some_and(|root| current.starts_with(root));
        let executable = if appimage {
            current
                .parent()
                .map(|parent| parent.join("rkdevtool-cli"))
                .filter(|path| path.is_file())
                .ok_or_else(|| {
                    NativeError::new(
                        "disk_helper",
                        "The AppImage is missing its bundled disk worker CLI",
                    )
                })?
        } else {
            current
        };
        // AppImage FUSE mounts may deny access to a different UID, including
        // root. The bundled CLI has no GTK dependency and can run independently.
        let copied = _temporary.join("rkdevtool-disk-worker");
        std::fs::copy(executable, &copied)?;
        std::fs::set_permissions(&copied, std::fs::Permissions::from_mode(0o700))?;
        Ok(copied)
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(current)
    }
}

fn launch(
    executable: &std::path::Path,
    address: SocketAddr,
    auth_path: &std::path::Path,
    diagnostic: std::fs::File,
) -> Result<Child> {
    let mut command;
    #[cfg(target_os = "linux")]
    {
        command = Command::new("/usr/bin/pkexec");
        command
            .arg(executable)
            .args([WORKER_ARG, &address.to_string()])
            .arg(auth_path);
    }
    #[cfg(windows)]
    {
        let quote = |value: &str| format!("'{}'", value.replace('\'', "''"));
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
        }
        let mut directory = vec![0u16; 32768];
        let count =
            unsafe { GetSystemDirectoryW(directory.as_mut_ptr(), directory.len() as u32) } as usize;
        if count == 0 || count >= directory.len() {
            return Err(std::io::Error::last_os_error().into());
        }
        let system = PathBuf::from(String::from_utf16_lossy(&directory[..count]));
        command = Command::new(system.join(r"WindowsPowerShell\v1.0\powershell.exe"));
        // Start-Process joins ArgumentList into a Windows command line. Quote
        // the authentication path because the user's Temp path may have spaces.
        let arguments = format!("{WORKER_ARG} {address} \"{}\"", auth_path.display());
        command.args(["-NoProfile", "-NonInteractive", "-Command", &format!("$p = Start-Process -FilePath {} -ArgumentList {} -Verb RunAs -Wait -PassThru; exit $p.ExitCode", quote(&executable.to_string_lossy()), quote(&arguments))]);
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = (executable, address, auth_path, diagnostic);
        return Err(NativeError::new(
            "unsupported",
            "Disk authorization is unsupported on this OS",
        ));
    }
    #[cfg(unix)]
    command.current_dir("/");
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(diagnostic))
        .spawn()
        .map_err(|e| {
            NativeError::new(
                "disk_authorization",
                format!("Cannot request administrator authorization: {e}"),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accepted_connection_waits_for_a_delayed_fragmented_worker_hello() {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let token = "1".repeat(64);
        let worker_token = token.clone();
        let worker = std::thread::spawn(move || -> Result<()> {
            let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(1))?;
            stream.set_read_timeout(Some(Duration::from_secs(2)))?;
            let mut reader = BufReader::new(stream.try_clone()?);
            let challenge: String = receive(&mut reader)?;
            let nonce = "2".repeat(64);
            let proof = authenticator(&worker_token, b"child", &challenge, &nonce)
                .finalize()
                .into_bytes()
                .to_vec();
            let mut hello = serde_json::to_vec(&Hello {
                nonce: nonce.clone(),
                proof,
            })
            .unwrap();
            hello.push(b'\n');
            std::thread::sleep(Duration::from_millis(75));
            let middle = hello.len() / 2;
            stream.write_all(&hello[..middle])?;
            std::thread::sleep(Duration::from_millis(25));
            stream.write_all(&hello[middle..])?;
            let proof: Vec<u8> = receive(&mut reader)?;
            verify_proof(&worker_token, b"parent", &challenge, &nonce, &proof)
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        let connection = loop {
            match listener.accept() {
                Ok((connection, _)) => break connection,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "Worker did not connect");
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("Cannot accept worker: {error}"),
            }
        };
        // Reproduce Darwin's inherited mode on every CI platform. The real
        // handshake must wait for a delayed peer even if accept returned a
        // nonblocking socket.
        connection.set_nonblocking(true).unwrap();
        let result = authenticate_worker(connection, &token);
        let worker_result = worker.join().unwrap();
        assert!(result.is_ok(), "Parent handshake failed: {result:?}");
        assert!(
            worker_result.is_ok(),
            "Worker handshake failed: {worker_result:?}"
        );
    }
    #[cfg(unix)]
    #[test]
    fn launcher_preserves_stderr_and_distinguishes_cancellation() {
        use std::os::unix::process::ExitStatusExt;
        let status = std::process::ExitStatus::from_raw(1 << 8);
        let denied = launch_failure(status, "execution error: Operation not permitted (1)");
        assert_eq!(denied.code, "disk_authorization");
        assert!(denied.message.contains("Operation not permitted"));
        assert!(!denied.message.contains("cancelled"));
        let cancelled = launch_failure(status, "execution error: User canceled. (-128)");
        assert_eq!(cancelled.code, "disk_authorization_cancelled");

        let diagnostic = tempfile::NamedTempFile::new().unwrap();
        let process = Command::new("/bin/sh")
            .args(["-c", "printf 'helper launch denied' >&2; exit 1"])
            .stderr(Stdio::from(diagnostic.reopen().unwrap()))
            .spawn()
            .unwrap();
        let mut launcher = Launcher {
            process,
            diagnostic,
        };
        let status = launcher.process.wait().unwrap();
        assert!(launcher
            .failure(status)
            .message
            .contains("helper launch denied"));
        let disconnected =
            launcher.channel_failure(NativeError::new("disk_helper", "disconnected"));
        assert_eq!(disconnected.code, "disk_helper");
        assert!(disconnected.message.contains("disconnected"));
        assert!(disconnected.message.contains("helper launch denied"));
        let cancelled = launcher.channel_failure(NativeError::new("cancelled", "cancelled"));
        assert_eq!(cancelled.message, "cancelled");
    }
    #[test]
    fn worker_messages_require_a_bounded_complete_json_line() {
        let mut valid = std::io::Cursor::new(b"{\"ok\":true}\n");
        assert_eq!(
            receive::<serde_json::Value>(&mut valid).unwrap()["ok"],
            true
        );
        for bytes in [
            b"{}".to_vec(),
            Vec::new(),
            b"not-json\n".to_vec(),
            vec![b'x'; MAX_MESSAGE as usize + 1],
        ] {
            assert!(receive::<serde_json::Value>(&mut std::io::Cursor::new(bytes)).is_err());
        }
    }
    #[test]
    fn mutual_authentication_rejects_reflection_replay_and_wrong_secret() {
        let server = "1".repeat(64);
        let child = "2".repeat(64);
        let key = "3".repeat(64);
        let proof = authenticator(&key, b"child", &server, &child)
            .finalize()
            .into_bytes();
        assert!(verify_proof(&key, b"child", &server, &child, &proof).is_ok());
        assert!(verify_proof(&key, b"parent", &server, &child, &proof).is_err());
        assert!(verify_proof(&key, b"child", &child, &server, &proof).is_err());
        assert!(verify_proof(&server, b"child", &server, &child, &proof).is_err());
        assert!(verify_proof(&key, b"child", "short", &child, &proof).is_err());
    }
}
