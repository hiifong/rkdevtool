//! Obtain a narrowly scoped disk handle from macOS without running Rust disk
//! operations as root. authopen returns the handle over a Unix socket, keeping
//! the caller's login session and privacy identity for all subsequent I/O.
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use rkdevtool_core::CancellationToken;

use crate::{NativeError, Result};

const AUTHORIZATION_TIMEOUT: Duration = Duration::from_secs(180);
const DIAGNOSTIC_LIMIT: u64 = 8192;

struct Authorization {
    process: Child,
    diagnostic: tempfile::NamedTempFile,
}
impl Authorization {
    fn diagnostic(&self) -> String {
        self.diagnostic
            .reopen()
            .and_then(|file| {
                let mut bytes = Vec::new();
                file.take(DIAGNOSTIC_LIMIT).read_to_end(&mut bytes)?;
                Ok(String::from_utf8_lossy(&bytes).trim().to_owned())
            })
            .unwrap_or_default()
    }
    fn failure(&self, status: ExitStatus, reply: &DescriptorReply) -> NativeError {
        let mut diagnostic = self.diagnostic();
        let cancelled = reply.bytes.get(1) == Some(&(libc::ECANCELED as u8))
            || diagnostic.contains("-60006")
            || diagnostic.to_ascii_lowercase().contains("canceled")
            || diagnostic.to_ascii_lowercase().contains("cancelled");
        if cancelled {
            return NativeError::new(
                "disk_authorization_cancelled",
                "Administrator authorization was cancelled",
            );
        }
        if diagnostic.is_empty()
            && reply.bytes.len() == 2
            && reply.bytes[0] == 0
            && reply.bytes[1] != 0
        {
            diagnostic = io::Error::from_raw_os_error(i32::from(reply.bytes[1])).to_string();
        }
        NativeError::new(
            "disk_authorization",
            format!(
                "macOS could not authorize access to the selected disk ({status}){}",
                if diagnostic.is_empty() {
                    String::new()
                } else {
                    format!(": {diagnostic}")
                }
            ),
        )
    }
}
impl Drop for Authorization {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// `-o` passes exact open(2) flags. In particular, never use authopen's `-w`,
/// which defaults to truncating the target, or allow create/truncate flags.
pub(crate) fn open(path: &Path, flags: libc::c_int, cancel: &CancellationToken) -> Result<File> {
    validate_flags(flags)?;
    check_cancel(cancel)?;
    let (receiver, output) = UnixStream::pair()?;
    receiver.set_nonblocking(true)?;
    let diagnostic = tempfile::NamedTempFile::new()?;
    let output: OwnedFd = output.into();
    let process = Command::new("/usr/libexec/authopen")
        .args(["-stdoutpipe", "-o", &flags.to_string()])
        .arg(path)
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::from(output))
        .stderr(Stdio::from(diagnostic.reopen()?))
        .spawn()
        .map_err(|error| {
            NativeError::new(
                "disk_authorization",
                format!("Cannot request macOS disk authorization: {error}"),
            )
        })?;
    let mut authorization = Authorization {
        process,
        diagnostic,
    };
    let file = wait_for_descriptor(
        &mut authorization,
        &receiver,
        cancel,
        Instant::now() + AUTHORIZATION_TIMEOUT,
    )?;
    check_cancel(cancel)?;
    // SAFETY: file owns a live descriptor; F_GETFL takes no pointer arguments.
    let actual = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFL) };
    if actual < 0 {
        return Err(io::Error::last_os_error().into());
    }
    if actual & libc::O_ACCMODE != flags & libc::O_ACCMODE {
        return Err(protocol_error(
            "macOS returned an unexpected disk access mode",
        ));
    }
    Ok(file)
}

fn validate_flags(flags: libc::c_int) -> Result<()> {
    let allowed = libc::O_ACCMODE | libc::O_CLOEXEC | libc::O_EXLOCK | libc::O_NONBLOCK;
    if flags & !allowed != 0 || !matches!(flags & libc::O_ACCMODE, libc::O_RDONLY | libc::O_RDWR) {
        return Err(NativeError::invalid(
            "Disk authorization requires read-only or read/write flags without creating or truncating files",
        ));
    }
    Ok(())
}

fn check_cancel(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        return Err(NativeError::new(
            "cancelled",
            "Disk authorization cancelled",
        ));
    }
    Ok(())
}

fn protocol_error(message: &str) -> NativeError {
    NativeError::new("disk_authorization", message)
}

fn wait_for_descriptor(
    authorization: &mut Authorization,
    receiver: &UnixStream,
    cancel: &CancellationToken,
    deadline: Instant,
) -> Result<File> {
    let mut reply = DescriptorReply::default();
    loop {
        check_cancel(cancel)?;
        if Instant::now() >= deadline {
            return Err(protocol_error(
                "Timed out waiting for macOS disk authorization",
            ));
        }
        reply.drain(receiver)?;
        if let Some(status) = authorization.process.try_wait()? {
            // The child may have sent the descriptor between drain and wait.
            // Drain once more after exit before interpreting its complete reply.
            reply.drain(receiver)?;
            if !status.success() {
                return Err(authorization.failure(status, &reply));
            }
            return reply.finish();
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[derive(Default)]
struct DescriptorReply {
    bytes: Vec<u8>,
    descriptors: Vec<OwnedFd>,
}
impl DescriptorReply {
    fn drain(&mut self, receiver: &UnixStream) -> Result<()> {
        loop {
            let mut bytes = [0u8; 3];
            let mut iov = libc::iovec {
                iov_base: bytes.as_mut_ptr().cast(),
                iov_len: bytes.len(),
            };
            // usize alignment is sufficient for Darwin cmsghdr and RawFd.
            let mut control = [0usize; 32];
            // SAFETY: zero initializes unused msghdr fields. All active pointers
            // below refer to live, writable buffers for the duration of recvmsg.
            let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
            message.msg_iov = &mut iov;
            message.msg_iovlen = 1;
            message.msg_control = control.as_mut_ptr().cast();
            message.msg_controllen = std::mem::size_of_val(&control) as libc::socklen_t;
            // SAFETY: receiver owns a live socket; message contains writable
            // storage with the lengths and alignments described above.
            let count = unsafe { libc::recvmsg(receiver.as_raw_fd(), &mut message, 0) };
            if count < 0 {
                let error = io::Error::last_os_error();
                match error.kind() {
                    io::ErrorKind::WouldBlock => return Ok(()),
                    io::ErrorKind::Interrupted => continue,
                    _ => return Err(error.into()),
                }
            }
            if count == 0 {
                return Ok(());
            }
            let mut valid = true;
            let control_start = control.as_ptr() as usize;
            let control_end = control_start
                + (message.msg_controllen as usize).min(std::mem::size_of_val(&control));
            // SAFETY: recvmsg initialized ancillary headers inside this aligned
            // buffer. Each header is bounds-checked before its fields/data are
            // read, and each received descriptor is immediately owned so errors
            // close every descriptor rather than leaking privileged disk handles.
            unsafe {
                let mut header = libc::CMSG_FIRSTHDR(&message);
                while !header.is_null() {
                    let address = header as usize;
                    if address < control_start
                        || address.saturating_add(std::mem::size_of::<libc::cmsghdr>())
                            > control_end
                    {
                        valid = false;
                        break;
                    }
                    let length = (*header).cmsg_len as usize;
                    let empty_length = libc::CMSG_LEN(0) as usize;
                    if length < empty_length || address.saturating_add(length) > control_end {
                        valid = false;
                        break;
                    }
                    let payload = length - empty_length;
                    if (*header).cmsg_level == libc::SOL_SOCKET
                        && (*header).cmsg_type == libc::SCM_RIGHTS
                    {
                        if !payload.is_multiple_of(std::mem::size_of::<RawFd>()) {
                            valid = false;
                        }
                        for index in 0..payload / std::mem::size_of::<RawFd>() {
                            let descriptor = std::ptr::read_unaligned(
                                libc::CMSG_DATA(header).cast::<RawFd>().add(index),
                            );
                            if descriptor < 0 {
                                valid = false;
                            } else {
                                let descriptor = OwnedFd::from_raw_fd(descriptor);
                                // Set CLOEXEC immediately after reception, before
                                // waiting for authopen to exit, rather than leave
                                // this disk handle inheritable during that wait.
                                if libc::fcntl(
                                    descriptor.as_raw_fd(),
                                    libc::F_SETFD,
                                    libc::FD_CLOEXEC,
                                ) < 0
                                {
                                    valid = false;
                                }
                                self.descriptors.push(descriptor);
                            }
                        }
                    } else {
                        valid = false;
                    }
                    header = libc::CMSG_NXTHDR(&message, header);
                }
            }
            self.bytes.extend_from_slice(&bytes[..count as usize]);
            if !valid
                || message.msg_flags & libc::MSG_CTRUNC != 0
                || self.bytes.len() > 2
                || self.descriptors.len() > 1
            {
                return Err(protocol_error(
                    "Invalid macOS disk authorization descriptor message",
                ));
            }
        }
    }

    fn finish(mut self) -> Result<File> {
        // authopen uses the Stevens send_fd framing: [0, 0] + SCM_RIGHTS on
        // success, or [0, errno] without a descriptor when open fails. Accept
        // split data bytes but never fall back to reading a stdout byte stream.
        if self.bytes != [0, 0] || self.descriptors.len() != 1 {
            return Err(protocol_error(
                "macOS disk authorization did not return one valid disk handle",
            ));
        }
        let descriptor = self
            .descriptors
            .pop()
            .ok_or_else(|| protocol_error("Missing macOS disk authorization handle"))?;
        Ok(File::from(descriptor))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Seek, SeekFrom, Write};

    fn send_reply(stream: &UnixStream, bytes: &[u8], descriptors: &[RawFd]) {
        let mut control = [0usize; 32];
        let mut iov = libc::iovec {
            iov_base: bytes.as_ptr().cast_mut().cast(),
            iov_len: bytes.len(),
        };
        // SAFETY: the test constructs valid ancillary storage below, and all
        // pointers remain live until sendmsg has consumed the data.
        let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
        message.msg_iov = &mut iov;
        message.msg_iovlen = 1;
        if !descriptors.is_empty() {
            let byte_count = std::mem::size_of_val(descriptors);
            // SAFETY: the bounded test payload fits the aligned control buffer.
            unsafe {
                message.msg_control = control.as_mut_ptr().cast();
                message.msg_controllen = libc::CMSG_SPACE(byte_count as u32);
                let header = libc::CMSG_FIRSTHDR(&message);
                (*header).cmsg_level = libc::SOL_SOCKET;
                (*header).cmsg_type = libc::SCM_RIGHTS;
                (*header).cmsg_len = libc::CMSG_LEN(byte_count as u32);
                std::ptr::copy_nonoverlapping(
                    descriptors.as_ptr().cast::<u8>(),
                    libc::CMSG_DATA(header),
                    byte_count,
                );
            }
        }
        // SAFETY: the sender owns the socket; all message storage is live and
        // the sent descriptors stay owned by the test.
        assert_eq!(
            unsafe { libc::sendmsg(stream.as_raw_fd(), &message, libc::MSG_NOSIGNAL) },
            bytes.len() as isize
        );
    }

    #[test]
    fn authopen_returns_a_read_only_regular_file_handle_without_a_prompt() {
        let mut source = tempfile::NamedTempFile::new().unwrap();
        source.write_all(b"image contents").unwrap();
        let mut file = open(source.path(), libc::O_RDONLY, &CancellationToken::default()).unwrap();
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"image contents");
        assert!(file.write_all(b"x").is_err());
        // SAFETY: file owns a live descriptor; F_GETFD has no pointer argument.
        assert_ne!(
            unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFD) } & libc::FD_CLOEXEC,
            0
        );
    }

    #[test]
    fn authopen_passes_read_write_flags_without_truncating_the_regular_file() {
        let mut source = tempfile::NamedTempFile::new().unwrap();
        source.write_all(b"image contents").unwrap();
        let mut file = open(
            source.path(),
            libc::O_RDWR | libc::O_CLOEXEC | libc::O_EXLOCK | libc::O_NONBLOCK,
            &CancellationToken::default(),
        )
        .unwrap();
        assert_eq!(file.metadata().unwrap().len(), 14);
        file.seek(SeekFrom::Start(0)).unwrap();
        file.write_all(b"IMAGE").unwrap();
        assert_eq!(std::fs::read(source.path()).unwrap(), b"IMAGE contents");
    }

    #[test]
    fn destructive_flags_are_rejected_and_cancellation_precedes_process_launch() {
        for flags in [
            libc::O_WRONLY,
            libc::O_RDWR | libc::O_TRUNC,
            libc::O_RDWR | libc::O_CREAT,
        ] {
            assert!(validate_flags(flags).is_err());
        }
        let cancellation = CancellationToken::default();
        cancellation.cancel();
        assert_eq!(
            open(
                Path::new("/nonexistent-cancelled-test"),
                libc::O_RDONLY,
                &cancellation
            )
            .unwrap_err()
            .code,
            "cancelled"
        );
    }

    #[test]
    fn descriptor_reply_accepts_split_framing_and_rejects_missing_extra_or_bad_handles() {
        let mut source = tempfile::NamedTempFile::new().unwrap();
        source.write_all(b"image").unwrap();
        let file = File::open(source.path()).unwrap();
        let (sender, receiver) = UnixStream::pair().unwrap();
        receiver.set_nonblocking(true).unwrap();
        send_reply(&sender, &[0], &[file.as_raw_fd()]);
        let mut reply = DescriptorReply::default();
        reply.drain(&receiver).unwrap();
        assert_eq!(reply.bytes, [0]);
        send_reply(&sender, &[0], &[]);
        reply.drain(&receiver).unwrap();
        assert!(reply.finish().is_ok());

        for (bytes, descriptors) in [
            (vec![0, 0], vec![]),
            (vec![1, 0], vec![file.as_raw_fd()]),
            (vec![0, 0, 0], vec![file.as_raw_fd()]),
            (vec![0, 0], vec![file.as_raw_fd(), file.as_raw_fd()]),
        ] {
            let (sender, receiver) = UnixStream::pair().unwrap();
            receiver.set_nonblocking(true).unwrap();
            send_reply(&sender, &bytes, &descriptors);
            let mut reply = DescriptorReply::default();
            if reply.drain(&receiver).is_ok() {
                assert!(reply.finish().is_err());
            }
        }
    }

    #[test]
    fn pending_authorization_is_cancelled_and_reaped_without_a_disk() {
        let (receiver, _sender) = UnixStream::pair().unwrap();
        receiver.set_nonblocking(true).unwrap();
        let diagnostic = tempfile::NamedTempFile::new().unwrap();
        let process = Command::new("/bin/sleep").arg("10").spawn().unwrap();
        let mut authorization = Authorization {
            process,
            diagnostic,
        };
        let cancel = CancellationToken::default();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(25));
                cancel.cancel();
            });
            assert_eq!(
                wait_for_descriptor(
                    &mut authorization,
                    &receiver,
                    &cancel,
                    Instant::now() + Duration::from_secs(1),
                )
                .unwrap_err()
                .code,
                "cancelled"
            );
        });
        authorization.process.kill().unwrap();
        let status = authorization.process.wait().unwrap();
        assert!(!status.success());
    }

    #[test]
    fn authorization_failure_preserves_system_errors_and_recognizes_user_cancellation() {
        for (diagnostic_text, expected_code) in [
            ("Operation not permitted", "disk_authorization"),
            (
                "AuthorizationCopyRights failed: -60006",
                "disk_authorization_cancelled",
            ),
        ] {
            let (receiver, output) = UnixStream::pair().unwrap();
            receiver.set_nonblocking(true).unwrap();
            let diagnostic = tempfile::NamedTempFile::new().unwrap();
            let output: OwnedFd = output.into();
            let process = Command::new("/bin/sh")
                .args([
                    "-c",
                    "printf '%s' \"$1\" >&2; exit 1",
                    "test",
                    diagnostic_text,
                ])
                .stdout(Stdio::from(output))
                .stderr(Stdio::from(diagnostic.reopen().unwrap()))
                .spawn()
                .unwrap();
            let mut authorization = Authorization {
                process,
                diagnostic,
            };
            let failure = wait_for_descriptor(
                &mut authorization,
                &receiver,
                &CancellationToken::default(),
                Instant::now() + Duration::from_secs(1),
            )
            .unwrap_err();
            assert_eq!(failure.code, expected_code);
            if expected_code == "disk_authorization" {
                assert!(failure.message.contains(diagnostic_text));
            }
        }
    }
}
