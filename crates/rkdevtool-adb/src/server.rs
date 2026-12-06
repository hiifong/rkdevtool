//! Bounded access to an already-running loopback ADB server. This module never
//! launches an adb executable, manages a server process, or claims a USB interface.
use std::{
    io::{BufRead, Read, Write},
    net::{Ipv4Addr, Shutdown, SocketAddrV4, TcpStream},
    sync::mpsc,
    time::Duration,
};

use adb_client::server_device::ADBServerDevice;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};

use crate::{
    terminal::{emit_bytes, event_log, read_controls, window_size, ShellParser},
    AdbDevice, AdbError, AdbTerminalInput, Result,
};

const SERVER: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 5037);
const CONNECT_TIMEOUT: Duration = Duration::from_millis(300);
const QUERY_TIMEOUT: Duration = Duration::from_secs(2);
const WRITE_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_BODY: usize = 65535;
const MAX_SYNC_DATA: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ServerEntry {
    pub serial: String,
    pub usb_path: String,
    pub model: String,
    /// Raw ADB state: device, unauthorized, offline, and so on.
    pub state: String,
    pub transport_id: u32,
}

impl ServerEntry {
    pub fn id(&self) -> String {
        format!(
            "adb-server:{}:{}:{}",
            self.transport_id,
            hex(self.serial.as_bytes()),
            hex(self.usb_path.as_bytes())
        )
    }
    pub fn device(&self) -> AdbDevice {
        AdbDevice {
            id: self.id(),
            serial: self.serial.clone(),
            label: if self.model.is_empty() {
                format!("ADB {}", self.serial)
            } else {
                self.model.replace('_', " ")
            },
            state: match self.state.as_str() {
                "device" => "connected",
                "unauthorized" => "unauthorized",
                _ => "offline",
            }
            .into(),
            transport: "server".into(),
        }
    }
}

pub(crate) fn probe_existing() -> Result<Option<Vec<ServerEntry>>> {
    probe_at(SERVER)
}

fn probe_at(address: SocketAddrV4) -> Result<Option<Vec<ServerEntry>>> {
    let mut stream = match connect(address, QUERY_TIMEOUT) {
        Ok(stream) => stream,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::ConnectionRefused
                    | std::io::ErrorKind::TimedOut
                    | std::io::ErrorKind::NotConnected
            ) =>
        {
            return Ok(None)
        }
        Err(error) => return Err(server_error(error)),
    };
    request(&mut stream, "host:devices-l")?;
    Ok(Some(parse_devices(&read_body(&mut stream)?)?))
}

pub(crate) fn select(id: &str) -> Result<ServerEntry> {
    let entries = probe_existing()?.ok_or_else(|| {
        AdbError::new(
            "adb_server_unavailable",
            "The existing local ADB server is no longer available",
        )
    })?;
    select_from(entries, id)
}

fn select_from(entries: Vec<ServerEntry>, id: &str) -> Result<ServerEntry> {
    let mut matches = entries.into_iter().filter(|entry| entry.id() == id);
    let selected = matches.next().ok_or_else(|| {
        AdbError::new(
            "device_not_found",
            "The exact ADB server transport changed; refresh devices and select the board again",
        )
    })?;
    if matches.next().is_some() {
        return Err(AdbError::new(
            "ambiguous_device",
            "ADB server transport identity is ambiguous",
        ));
    }
    match selected.state.as_str() {
        "device" => Ok(selected),
        "unauthorized" => Err(AdbError::new(
            "unauthorized",
            "Unlock the selected board and authorize the computer already used by the ADB server",
        )),
        _ => Err(AdbError::new(
            "adb_offline",
            "The selected board is offline in the existing ADB server",
        )),
    }
}

pub(crate) fn client(entry: &ServerEntry) -> Result<ADBServerDevice> {
    let entry = select(&entry.id())?;
    // Unlike ADBServer::connect, ADBServerDevice only connects to the existing socket.
    // Its private socket has no timeout setter; the owning worker's deadline/cancel
    // remains responsible for stopping and reaping any blocked upstream operation.
    Ok(ADBServerDevice::new_with_transport_id(
        entry.transport_id,
        Some(SERVER),
    ))
}

/// Keep shell-v2 status and stderr rather than relying on the upstream client's
/// clean-EOF handling, which discards an exit frame in adb_client 4.0.1.
pub(crate) fn shell_command(
    entry: &ServerEntry,
    command: &str,
    stdout: Option<&mut dyn Write>,
    stderr: Option<&mut dyn Write>,
) -> Result<Option<u32>> {
    let entry = select(&entry.id())?;
    shell_command_at(&entry, SERVER, command, stdout, stderr)
}

fn shell_command_at(
    entry: &ServerEntry,
    address: SocketAddrV4,
    command: &str,
    mut stdout: Option<&mut dyn Write>,
    mut stderr: Option<&mut dyn Write>,
) -> Result<Option<u32>> {
    let shell_v2 = supports_shell_v2(entry, address)?;
    let mut stream = connect(address, QUERY_TIMEOUT).map_err(server_error)?;
    request(
        &mut stream,
        &format!("host:transport-id:{}", entry.transport_id),
    )?;
    request(
        &mut stream,
        &format!(
            "{}:{command}",
            if shell_v2 { "shell,v2,raw" } else { "shell" }
        ),
    )?;
    // Commands may legitimately be silent. The service owns their overall
    // deadline and cancellation; a read timeout is only a polling interval.
    stream
        .set_read_timeout(Some(Duration::from_millis(100)))
        .map_err(server_error)?;
    let mut parser = ShellParser::default();
    let mut buffer = [0; MAX_SYNC_DATA];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) => return parser.finish(shell_v2),
            Ok(count) if shell_v2 => {
                parser.accept_with(&buffer[..count], |channel, bytes| {
                    if channel == 2 {
                        if let Some(output) = stderr.as_mut() {
                            output.write_all(bytes)?;
                            return Ok(());
                        }
                    }
                    if let Some(output) = stdout.as_mut() {
                        output.write_all(bytes)?;
                    }
                    Ok(())
                })?;
            }
            Ok(count) => {
                if let Some(output) = stdout.as_mut() {
                    output.write_all(&buffer[..count])?;
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(error) => return Err(server_error(error)),
        }
    }
}

fn supports_shell_v2(entry: &ServerEntry, address: SocketAddrV4) -> Result<bool> {
    let mut features = connect(address, QUERY_TIMEOUT).map_err(server_error)?;
    request(
        &mut features,
        &format!("host:transport-id:{}", entry.transport_id),
    )?;
    request(&mut features, "host:features")?;
    let features = read_body(&mut features)?;
    Ok(std::str::from_utf8(&features)
        .map_err(|_| protocol("ADB server features are not UTF-8"))?
        .split(',')
        .any(|feature| feature == "shell_v2"))
}

pub(crate) fn run_terminal(
    entry: &ServerEntry,
    cols: u16,
    rows: u16,
    input: impl BufRead + Send + 'static,
) -> Result<Value> {
    let entry = select(&entry.id())?;
    run_terminal_at(&entry, SERVER, cols, rows, input)
}

fn run_terminal_at(
    entry: &ServerEntry,
    address: SocketAddrV4,
    cols: u16,
    rows: u16,
    input: impl BufRead + Send + 'static,
) -> Result<Value> {
    let shell_v2 = supports_shell_v2(entry, address)?;
    let mut stream = connect(address, QUERY_TIMEOUT).map_err(server_error)?;
    request(
        &mut stream,
        &format!("host:transport-id:{}", entry.transport_id),
    )?;
    request(
        &mut stream,
        if shell_v2 {
            "shell,v2,TERM=xterm-256color,pty:"
        } else {
            "shell:"
        },
    )?;
    stream
        .set_read_timeout(Some(Duration::from_millis(10)))
        .map_err(server_error)?;
    if shell_v2 {
        shell_write(&mut stream, 5, &window_size(cols, rows))?;
    } else {
        event_log(
            "This device uses legacy ADB: live terminal resize is unavailable",
            None,
        )?;
    }
    let (sender, controls) = mpsc::sync_channel(16);
    std::thread::spawn(move || read_controls(input, sender));
    event_log(
        "Interactive ADB terminal is ready through the existing local server",
        Some("terminal_ready"),
    )?;
    let mut parser = ShellParser::default();
    let mut buffer = [0; MAX_SYNC_DATA];
    loop {
        match controls.try_recv() {
            Ok(Ok(AdbTerminalInput::Input { data })) => {
                let bytes = STANDARD
                    .decode(data)
                    .map_err(|_| AdbError::invalid("Terminal input must be base64 encoded"))?;
                if shell_v2 {
                    shell_write(&mut stream, 0, &bytes)?;
                } else {
                    stream.write_all(&bytes).map_err(server_error)?;
                }
            }
            Ok(Ok(AdbTerminalInput::Resize { cols, rows })) if shell_v2 => {
                shell_write(&mut stream, 5, &window_size(cols, rows))?
            }
            Ok(Ok(AdbTerminalInput::Resize { .. })) => {}
            Ok(Ok(AdbTerminalInput::Close)) | Err(mpsc::TryRecvError::Disconnected) => {
                let _ = stream.shutdown(Shutdown::Both);
                return Ok(json!({"exit_code": parser.exit_code}));
            }
            Ok(Err(error)) => return Err(error),
            Err(mpsc::TryRecvError::Empty) => {}
        }
        match stream.read(&mut buffer) {
            Ok(0) => return Ok(json!({"exit_code": parser.finish(shell_v2)?})),
            Ok(count) => {
                if shell_v2 {
                    parser.accept(&buffer[..count])?;
                } else {
                    emit_bytes(&buffer[..count])?;
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(error) => return Err(server_error(error)),
        }
    }
}

fn shell_write(stream: &mut TcpStream, channel: u8, bytes: &[u8]) -> Result<()> {
    stream.write_all(&[channel]).map_err(server_error)?;
    stream
        .write_all(&(bytes.len() as u32).to_le_bytes())
        .map_err(server_error)?;
    stream.write_all(bytes).map_err(server_error)?;
    Ok(())
}

fn connect(address: SocketAddrV4, read_timeout: Duration) -> std::io::Result<TcpStream> {
    let stream = TcpStream::connect_timeout(&address.into(), CONNECT_TIMEOUT)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(read_timeout))?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    Ok(stream)
}

fn request(stream: &mut TcpStream, service: &str) -> Result<()> {
    if service.len() > MAX_BODY {
        return Err(protocol("ADB server request exceeds its length limit"));
    }
    stream
        .write_all(format!("{:04x}", service.len()).as_bytes())
        .map_err(server_error)?;
    stream.write_all(service.as_bytes()).map_err(server_error)?;
    let mut status = [0; 4];
    stream.read_exact(&mut status).map_err(server_error)?;
    match &status {
        b"OKAY" => Ok(()),
        b"FAIL" => Err(AdbError::new(
            "adb_server",
            String::from_utf8_lossy(&read_body(stream)?).into_owned(),
        )),
        _ => Err(protocol("Invalid ADB server response status")),
    }
}

fn read_body(stream: &mut TcpStream) -> Result<Vec<u8>> {
    let mut length = [0; 4];
    stream.read_exact(&mut length).map_err(server_error)?;
    let length = std::str::from_utf8(&length)
        .ok()
        .and_then(|length| usize::from_str_radix(length, 16).ok())
        .filter(|&length| length <= MAX_BODY)
        .ok_or_else(|| protocol("Invalid ADB server body length"))?;
    let mut body = vec![0; length];
    stream.read_exact(&mut body).map_err(server_error)?;
    Ok(body)
}

fn parse_devices(body: &[u8]) -> Result<Vec<ServerEntry>> {
    let body =
        std::str::from_utf8(body).map_err(|_| protocol("ADB server device list is not UTF-8"))?;
    let mut entries = Vec::new();
    let mut transports = std::collections::HashSet::new();
    for line in body.lines().filter(|line| !line.trim().is_empty()) {
        let mut fields = line.split_whitespace();
        let serial = fields
            .next()
            .ok_or_else(|| protocol("ADB server device has no serial"))?;
        let state = fields
            .next()
            .ok_or_else(|| protocol("ADB server device has no state"))?;
        let fields: Vec<_> = fields.collect();
        let Some(usb) = fields
            .iter()
            .find_map(|field| field.strip_prefix("usb:"))
            .filter(|path| !path.is_empty())
        else {
            continue;
        };
        if serial.len() > 128
            || usb.len() > 64
            || serial.chars().any(char::is_control)
            || usb.chars().any(char::is_control)
        {
            return Err(protocol("ADB USB server identity exceeds its field limits"));
        }
        let transport_id = fields
            .iter()
            .find_map(|field| field.strip_prefix("transport_id:"))
            .and_then(|value| value.parse::<u32>().ok())
            .filter(|&id| id != 0)
            .ok_or_else(|| protocol("ADB USB server device has no valid transport ID"))?;
        if !transports.insert(transport_id) {
            return Err(protocol("ADB server reported duplicate transport IDs"));
        }
        let model = fields
            .iter()
            .find_map(|field| field.strip_prefix("model:"))
            .unwrap_or("")
            .to_owned();
        entries.push(ServerEntry {
            serial: serial.into(),
            state: state.into(),
            usb_path: usb.into(),
            model,
            transport_id,
        });
    }
    Ok(entries)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
fn protocol(message: &str) -> AdbError {
    AdbError::new("protocol", message)
}
fn server_error(error: std::io::Error) -> AdbError {
    let code = if matches!(
        error.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    ) {
        "timeout"
    } else {
        "adb_server"
    };
    AdbError::new(code, format!("Existing ADB server: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Cursor, net::TcpListener, thread};

    fn request_from(stream: &mut TcpStream) -> String {
        let mut length = [0; 4];
        stream.read_exact(&mut length).unwrap();
        let length = usize::from_str_radix(std::str::from_utf8(&length).unwrap(), 16).unwrap();
        let mut service = vec![0; length];
        stream.read_exact(&mut service).unwrap();
        String::from_utf8(service).unwrap()
    }
    fn response(stream: &mut TcpStream, body: &[u8]) {
        stream.write_all(b"OKAY").unwrap();
        stream
            .write_all(format!("{:04x}", body.len()).as_bytes())
            .unwrap();
        for fragment in body.chunks(2) {
            stream.write_all(fragment).unwrap();
        }
    }
    fn listener() -> (TcpListener, SocketAddrV4) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let std::net::SocketAddr::V4(address) = listener.local_addr().unwrap() else {
            panic!("IPv4 listener required");
        };
        (listener, address)
    }
    fn peer(listener: &TcpListener) -> TcpStream {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        stream
    }

    #[test]
    fn discovery_accepts_only_usb_entries_and_selection_checks_the_full_fingerprint() {
        let entries = parse_devices(b"same device usb:37945344X model:RK_3566 transport_id:1\nsame device usb:37945345X transport_id:2\n192.0.2.1:5555 device model:phone transport_id:3\nemulator-5554 device transport_id:4\n").unwrap();
        assert_eq!(entries.len(), 2);
        assert_ne!(entries[0].id(), entries[1].id());
        let first = select_from(entries.clone(), &entries[0].id()).unwrap();
        assert_eq!(first.transport_id, 1);
        assert_eq!(first.device().transport, "server");
        assert_eq!(first.device().state, "connected");
        let mut changed = entries.clone();
        changed[0].transport_id = 8;
        assert_eq!(
            select_from(changed, &entries[0].id()).unwrap_err().code,
            "device_not_found"
        );
        let mut unauthorized = entries.clone();
        unauthorized[0].state = "unauthorized".into();
        assert_eq!(
            select_from(unauthorized, &entries[0].id())
                .unwrap_err()
                .code,
            "unauthorized"
        );
        assert!(
            parse_devices(b"s device usb:a transport_id:1\ns device usb:b transport_id:1\n")
                .is_err()
        );
        assert!(parse_devices(b"s device usb:a transport_id:0\n").is_err());
        assert!(parse_devices(&[255]).is_err());
    }

    #[test]
    fn smart_socket_discovery_reads_fragmented_responses_without_starting_a_server() {
        let (listener, address) = listener();
        let server = thread::spawn(move || {
            let mut stream = peer(&listener);
            assert_eq!(request_from(&mut stream), "host:devices-l");
            response(&mut stream, b"serial device usb:37945344X transport_id:1\n");
        });
        let entries = probe_at(address).unwrap().unwrap();
        assert_eq!(entries[0].serial, "serial");
        server.join().unwrap();
        // A refused socket is just absence: there is no adb executable or start-server path.
        assert!(probe_at(address).unwrap().is_none());
    }

    #[test]
    fn malformed_and_failed_smart_socket_replies_are_rejected() {
        for reply in [
            b"WHAT".as_slice(),
            b"OKAYzzzz".as_slice(),
            b"FAIL0006denied".as_slice(),
            b"OKAY0005xx".as_slice(),
        ] {
            let (listener, address) = listener();
            let reply = reply.to_vec();
            let server = thread::spawn(move || {
                let mut stream = peer(&listener);
                assert_eq!(request_from(&mut stream), "host:devices-l");
                stream.write_all(&reply).unwrap();
            });
            assert!(probe_at(address).is_err());
            server.join().unwrap();
        }
    }

    struct HeldInput {
        cursor: Cursor<Vec<u8>>,
        release: mpsc::Receiver<()>,
    }
    impl Read for HeldInput {
        fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
            self.cursor.read(bytes)
        }
    }
    impl BufRead for HeldInput {
        fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
            if self.cursor.position() as usize == self.cursor.get_ref().len() {
                let _ = self.release.recv();
            }
            self.cursor.fill_buf()
        }
        fn consume(&mut self, amount: usize) {
            self.cursor.consume(amount);
        }
    }
    fn frame_from(stream: &mut TcpStream) -> (u8, Vec<u8>) {
        let mut header = [0; 5];
        stream.read_exact(&mut header).unwrap();
        let mut payload = vec![0; u32::from_le_bytes(header[1..5].try_into().unwrap()) as usize];
        stream.read_exact(&mut payload).unwrap();
        (header[0], payload)
    }
    fn feature_connection(listener: &TcpListener, v2: bool) {
        let mut stream = peer(listener);
        assert_eq!(request_from(&mut stream), "host:transport-id:1");
        stream.write_all(b"OKAY").unwrap();
        assert_eq!(request_from(&mut stream), "host:features");
        response(&mut stream, if v2 { b"shell_v2,cmd" } else { b"cmd" });
    }

    #[test]
    fn server_shell_preserves_nonzero_exit_and_separate_stderr_at_clean_eof() {
        let (listener, address) = listener();
        let server = thread::spawn(move || {
            feature_connection(&listener, true);
            let mut stream = peer(&listener);
            assert_eq!(request_from(&mut stream), "host:transport-id:1");
            stream.write_all(b"OKAY").unwrap();
            assert_eq!(request_from(&mut stream), "shell,v2,raw:exit 7");
            stream.write_all(b"OKAY").unwrap();
            shell_write(&mut stream, 1, "output 中\n".as_bytes()).unwrap();
            shell_write(&mut stream, 2, b"error\n").unwrap();
            for fragment in [b"\x03\x01".as_slice(), b"\0\0\0\x07".as_slice()] {
                stream.write_all(fragment).unwrap();
            }
        });
        let entry = parse_devices(b"serial device usb:test-port transport_id:1\n")
            .unwrap()
            .remove(0);
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let status = shell_command_at(
            &entry,
            address,
            "exit 7",
            Some(&mut stdout),
            Some(&mut stderr),
        )
        .unwrap();
        server.join().unwrap();
        assert_eq!(status, Some(7));
        assert_eq!(stdout, "output 中\n".as_bytes());
        assert_eq!(stderr, b"error\n");
    }

    #[test]
    fn server_shell_rejects_missing_or_truncated_v2_status_and_preserves_legacy_unknown() {
        for (v2, payload, expected) in [
            (true, Vec::new(), "adb_shell_incomplete"),
            (true, vec![3, 1, 0, 0, 0], "protocol"),
            (false, b"legacy merged output\n".to_vec(), "legacy"),
        ] {
            let (listener, address) = listener();
            let server = thread::spawn(move || {
                feature_connection(&listener, v2);
                let mut stream = peer(&listener);
                assert_eq!(request_from(&mut stream), "host:transport-id:1");
                stream.write_all(b"OKAY").unwrap();
                assert_eq!(
                    request_from(&mut stream),
                    if v2 {
                        "shell,v2,raw:command"
                    } else {
                        "shell:command"
                    }
                );
                stream.write_all(b"OKAY").unwrap();
                stream.write_all(&payload).unwrap();
            });
            let entry = parse_devices(b"serial device usb:test-port transport_id:1\n")
                .unwrap()
                .remove(0);
            let mut stdout = Vec::new();
            let result = shell_command_at(&entry, address, "command", Some(&mut stdout), None);
            server.join().unwrap();
            if v2 {
                assert_eq!(result.unwrap_err().code, expected);
            } else {
                assert_eq!(result.unwrap(), None);
                assert_eq!(stdout, b"legacy merged output\n");
            }
        }
    }

    #[test]
    fn server_terminal_streams_real_pty_input_resize_and_shell_v2_exit() {
        let (listener, address) = listener();
        let server = thread::spawn(move || {
            feature_connection(&listener, true);
            let mut stream = peer(&listener);
            assert_eq!(request_from(&mut stream), "host:transport-id:1");
            stream.write_all(b"OKAY").unwrap();
            assert_eq!(
                request_from(&mut stream),
                "shell,v2,TERM=xterm-256color,pty:"
            );
            stream.write_all(b"OKAY").unwrap();
            assert_eq!(frame_from(&mut stream), (5, b"24x80,0x0\0".to_vec()));
            assert_eq!(frame_from(&mut stream), (5, b"40x120,0x0\0".to_vec()));
            assert_eq!(frame_from(&mut stream), (0, vec![3, 0, 255]));
            // Fragmented exit status; the same production shell parser validates it.
            for bytes in [b"\x03\x01".as_slice(), b"\0\0\0\x07".as_slice()] {
                stream.write_all(bytes).unwrap();
            }
        });
        let entry = parse_devices(b"serial device usb:test-port transport_id:1\n")
            .unwrap()
            .remove(0);
        let (release, wait) = mpsc::channel();
        let input = HeldInput { cursor: Cursor::new(b"{\"type\":\"resize\",\"cols\":120,\"rows\":40}\n{\"type\":\"input\",\"data\":\"AwD/\"}\n".to_vec()), release: wait };
        let result = run_terminal_at(&entry, address, 80, 24, input).unwrap();
        assert_eq!(result["exit_code"], 7);
        let _ = release.send(());
        server.join().unwrap();
    }

    #[test]
    fn server_terminal_rejects_missing_shell_v2_exit_status() {
        let (listener, address) = listener();
        let server = thread::spawn(move || {
            feature_connection(&listener, true);
            let mut stream = peer(&listener);
            assert_eq!(request_from(&mut stream), "host:transport-id:1");
            stream.write_all(b"OKAY").unwrap();
            assert_eq!(
                request_from(&mut stream),
                "shell,v2,TERM=xterm-256color,pty:"
            );
            stream.write_all(b"OKAY").unwrap();
            frame_from(&mut stream);
        });
        let entry = parse_devices(b"serial device usb:test-port transport_id:1\n")
            .unwrap()
            .remove(0);
        let (release, wait) = mpsc::channel();
        let input = HeldInput {
            cursor: Cursor::new(Vec::new()),
            release: wait,
        };
        assert_eq!(
            run_terminal_at(&entry, address, 80, 24, input)
                .unwrap_err()
                .code,
            "adb_shell_incomplete"
        );
        let _ = release.send(());
        server.join().unwrap();
    }
}
