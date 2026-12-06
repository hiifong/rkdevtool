//! The upstream client's USB internals do not expose shell-v2 window-size frames.
//! This small single-stream adapter implements the public ADB and shell-v2 wire protocols
//! for PTYs; ordinary commands and sync transfers continue to use adb_client.
use std::{
    collections::VecDeque,
    io::{BufRead, Read},
    path::Path,
    sync::mpsc,
    time::{Duration, Instant},
};

use base64::{engine::general_purpose::STANDARD, Engine};
use rusb::{Context, Device, DeviceHandle, Direction, TransferType};
use serde_json::{json, Value};

use crate::{streams::emit, types::WorkerMessage, AdbError, AdbEvent, AdbTerminalInput, Result};

const CNXN: u32 = u32::from_le_bytes(*b"CNXN");
const AUTH: u32 = u32::from_le_bytes(*b"AUTH");
const OPEN: u32 = u32::from_le_bytes(*b"OPEN");
const OKAY: u32 = u32::from_le_bytes(*b"OKAY");
const WRTE: u32 = u32::from_le_bytes(*b"WRTE");
const CLSE: u32 = u32::from_le_bytes(*b"CLSE");
const MAX_PAYLOAD: usize = 1024 * 1024;
const MAX_CONTROL_BYTES: u64 = 32 * 1024;
const LOCAL_ID: u32 = 1;

struct Packet {
    command: u32,
    arg0: u32,
    arg1: u32,
    payload: Vec<u8>,
}

#[derive(Debug)]
struct PacketHeader {
    command: u32,
    arg0: u32,
    arg1: u32,
    length: usize,
    checksum: u32,
}
impl PacketHeader {
    fn decode(header: &[u8; 24]) -> Result<Self> {
        let value = |index: usize| {
            u32::from_le_bytes([
                header[index],
                header[index + 1],
                header[index + 2],
                header[index + 3],
            ])
        };
        let command = value(0);
        let length = value(12) as usize;
        if command ^ u32::MAX != value(20) || length > MAX_PAYLOAD {
            return Err(AdbError::new("protocol", "Invalid ADB packet header"));
        }
        Ok(Self {
            command,
            arg0: value(4),
            arg1: value(8),
            length,
            checksum: value(16),
        })
    }
    fn encode(command: u32, arg0: u32, arg1: u32, payload: &[u8]) -> Result<[u8; 24]> {
        if payload.len() > MAX_PAYLOAD {
            return Err(AdbError::new(
                "protocol",
                "ADB outgoing packet exceeds the payload limit",
            ));
        }
        let mut header = [0; 24];
        for (chunk, value) in header.as_chunks_mut::<4>().0.iter_mut().zip([
            command,
            arg0,
            arg1,
            payload.len() as u32,
            checksum(payload),
            command ^ u32::MAX,
        ]) {
            chunk.copy_from_slice(&value.to_le_bytes());
        }
        Ok(header)
    }
    fn packet(self, payload: Vec<u8>) -> Result<Packet> {
        if payload.len() != self.length || checksum(&payload) != self.checksum {
            return Err(AdbError::new(
                "protocol",
                "Invalid ADB packet length or checksum",
            ));
        }
        Ok(Packet {
            command: self.command,
            arg0: self.arg0,
            arg1: self.arg1,
            payload,
        })
    }
}

fn checksum(payload: &[u8]) -> u32 {
    payload.iter().map(|byte| u32::from(*byte)).sum()
}

fn read_fully(
    mut bytes: &mut [u8],
    mut read: impl FnMut(&mut [u8]) -> Result<usize>,
) -> Result<()> {
    while !bytes.is_empty() {
        let count = read(bytes)?;
        if count == 0 || count > bytes.len() {
            return Err(AdbError::new("usb", "ADB USB read made no progress"));
        }
        bytes = &mut bytes[count..];
    }
    Ok(())
}

fn write_fully(bytes: &[u8], mut write: impl FnMut(&[u8]) -> Result<usize>) -> Result<()> {
    let mut offset = 0;
    while offset < bytes.len() {
        let count = write(&bytes[offset..])?;
        if count == 0 || count > bytes.len() - offset {
            return Err(AdbError::new("usb", "ADB USB write made no progress"));
        }
        offset += count;
    }
    Ok(())
}

#[derive(Default)]
struct WriteWindow {
    awaiting_ack: bool,
}
impl WriteWindow {
    fn next(&mut self, pending: &mut VecDeque<Vec<u8>>) -> Option<Vec<u8>> {
        if self.awaiting_ack {
            return None;
        }
        let data = pending.pop_front()?;
        self.awaiting_ack = true;
        Some(data)
    }
    fn acknowledge(&mut self) -> Result<()> {
        if !self.awaiting_ack {
            return Err(AdbError::new(
                "protocol",
                "ADB sent an unexpected write acknowledgement",
            ));
        }
        self.awaiting_ack = false;
        Ok(())
    }
}

struct Connection {
    handle: DeviceHandle<Context>,
    interface: u8,
    input: u8,
    output: u8,
    output_packet_size: usize,
}

impl Connection {
    fn new(device: Device<Context>) -> Result<Self> {
        let descriptor = device.device_descriptor().map_err(usb_error)?;
        let handle = device.open().map_err(usb_error)?;
        let active = handle.active_configuration().map_err(usb_error)?;
        if active == 0 {
            return Err(AdbError::new(
                "usb",
                "ADB USB device is not configured; reconnect it before opening the terminal",
            ));
        }
        let mut candidates = Vec::new();
        for index in 0..descriptor.num_configurations() {
            let Ok(config) = device.config_descriptor(index) else {
                continue;
            };
            if config.number() != active {
                continue;
            }
            for interface in config.interfaces() {
                for descriptor in interface.descriptors() {
                    if (
                        descriptor.class_code(),
                        descriptor.sub_class_code(),
                        descriptor.protocol_code(),
                    ) != (0xff, 0x42, 1)
                    {
                        continue;
                    }
                    let mut inputs = Vec::new();
                    let mut outputs = Vec::new();
                    for endpoint in descriptor
                        .endpoint_descriptors()
                        .filter(|endpoint| endpoint.transfer_type() == TransferType::Bulk)
                    {
                        match endpoint.direction() {
                            Direction::In => inputs.push(endpoint.address()),
                            Direction::Out => outputs
                                .push((endpoint.address(), endpoint.max_packet_size() as usize)),
                        }
                    }
                    if !inputs.is_empty() && !outputs.is_empty() {
                        if inputs.len() != 1 || outputs.len() != 1 {
                            return Err(AdbError::new(
                                "usb",
                                "ADB interface has ambiguous bulk endpoints",
                            ));
                        }
                        let input = inputs[0];
                        let (output, output_packet_size) = outputs[0];
                        if output_packet_size == 0 {
                            return Err(AdbError::new(
                                "protocol",
                                "ADB USB endpoint has an invalid packet size",
                            ));
                        }
                        candidates.push((
                            descriptor.interface_number(),
                            descriptor.setting_number(),
                            input,
                            output,
                            output_packet_size,
                        ));
                    }
                }
            }
        }
        let [(interface, setting, input, output, output_packet_size)] = candidates.as_slice()
        else {
            return Err(AdbError::new(
                "usb",
                "Active USB configuration must contain exactly one complete ADB interface",
            ));
        };
        handle.claim_interface(*interface).map_err(usb_error)?;
        if *setting != 0 {
            handle
                .set_alternate_setting(*interface, *setting)
                .map_err(usb_error)?;
        }
        Ok(Self {
            handle,
            interface: *interface,
            input: *input,
            output: *output,
            output_packet_size: *output_packet_size,
        })
    }

    fn send(&self, command: u32, arg0: u32, arg1: u32, payload: &[u8]) -> Result<()> {
        let header = PacketHeader::encode(command, arg0, arg1, payload)?;
        self.write_all(&header)?;
        if !payload.is_empty() {
            self.write_all(payload)?;
        }
        Ok(())
    }

    fn write_all(&self, bytes: &[u8]) -> Result<()> {
        write_fully(bytes, |bytes| {
            self.handle
                .write_bulk(self.output, bytes, Duration::from_secs(3))
                .map_err(usb_error)
        })?;
        if bytes.len().is_multiple_of(self.output_packet_size) {
            self.handle
                .write_bulk(self.output, &[], Duration::from_secs(3))
                .map_err(usb_error)?;
        }
        Ok(())
    }

    fn receive(&self) -> Result<Option<Packet>> {
        let mut header = [0; 24];
        match self
            .handle
            .read_bulk(self.input, &mut header, Duration::from_millis(10))
        {
            Err(rusb::Error::Timeout) => return Ok(None),
            Err(error) => return Err(usb_error(error)),
            Ok(0) => return Ok(None),
            Ok(count) => self.read_rest(&mut header[count..])?,
        }
        let header = PacketHeader::decode(&header)?;
        let mut payload = vec![0; header.length];
        self.read_rest(&mut payload)?;
        Ok(Some(header.packet(payload)?))
    }

    fn read_rest(&self, bytes: &mut [u8]) -> Result<()> {
        read_fully(bytes, |bytes| {
            self.handle
                .read_bulk(self.input, bytes, Duration::from_secs(3))
                .map_err(usb_error)
        })
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let _ = self.handle.release_interface(self.interface);
    }
}

pub(crate) fn run(
    device: Device<Context>,
    key: &Path,
    cols: u16,
    rows: u16,
    input: impl BufRead + Send + 'static,
) -> Result<Value> {
    let connection = Connection::new(device)?;
    let (shell_v2, max_payload) = authenticate(&connection, key)?;
    let service = if shell_v2 {
        b"shell,v2,TERM=xterm-256color,pty:\0".as_slice()
    } else {
        b"shell:\0".as_slice()
    };
    connection.send(OPEN, LOCAL_ID, 0, service)?;
    let opened = Instant::now();
    let remote = loop {
        if opened.elapsed() > Duration::from_secs(15) {
            return Err(AdbError::new(
                "timeout",
                "ADB did not open the interactive shell",
            ));
        }
        let Some(packet) = connection.receive()? else {
            continue;
        };
        if packet.arg1 != LOCAL_ID {
            return Err(AdbError::new(
                "protocol",
                "ADB shell replied to a different stream",
            ));
        }
        match packet.command {
            OKAY if packet.arg0 != 0 => break packet.arg0,
            CLSE => {
                return Err(AdbError::new(
                    "unsupported",
                    "Device refused the interactive ADB shell service",
                ))
            }
            _ => {
                return Err(AdbError::new(
                    "protocol",
                    "Unexpected reply while opening ADB shell",
                ))
            }
        }
    };
    if !shell_v2 {
        event_log("This device uses legacy ADB: the PTY accepts input and Ctrl+C, but live resize is unavailable", None)?;
    }
    let (sender, controls) = mpsc::sync_channel(16);
    std::thread::spawn(move || read_controls(input, sender));
    let mut pending = VecDeque::new();
    if shell_v2 {
        queue_shell_frame(&mut pending, 5, &window_size(cols, rows), max_payload);
    }
    event_log("Interactive ADB terminal is ready", Some("terminal_ready"))?;
    let mut window = WriteWindow::default();
    let mut parser = ShellParser::default();
    loop {
        if pending.len() < 16 {
            match controls.try_recv() {
                Ok(Ok(AdbTerminalInput::Input { data })) => {
                    let data = STANDARD
                        .decode(data)
                        .map_err(|_| AdbError::invalid("Terminal input must be base64 encoded"))?;
                    if shell_v2 {
                        queue_shell_frame(&mut pending, 0, &data, max_payload);
                    } else {
                        for chunk in data.chunks(max_payload) {
                            pending.push_back(chunk.to_vec());
                        }
                    }
                }
                Ok(Ok(AdbTerminalInput::Resize { cols, rows })) if shell_v2 => {
                    queue_shell_frame(&mut pending, 5, &window_size(cols, rows), max_payload)
                }
                Ok(Ok(AdbTerminalInput::Resize { .. })) => {}
                Ok(Ok(AdbTerminalInput::Close)) | Err(mpsc::TryRecvError::Disconnected) => {
                    connection.send(CLSE, LOCAL_ID, remote, &[])?;
                    return Ok(json!({"exit_code": parser.exit_code}));
                }
                Ok(Err(error)) => return Err(error),
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(data) = window.next(&mut pending) {
            connection.send(WRTE, LOCAL_ID, remote, &data)?;
        }
        let Some(packet) = connection.receive()? else {
            continue;
        };
        if packet.arg0 != remote || packet.arg1 != LOCAL_ID {
            return Err(AdbError::new(
                "protocol",
                "ADB terminal received a packet for another stream",
            ));
        }
        match packet.command {
            OKAY => window.acknowledge()?,
            WRTE => {
                if shell_v2 {
                    parser.accept(&packet.payload)?;
                } else {
                    emit_bytes(&packet.payload)?;
                }
                connection.send(OKAY, LOCAL_ID, remote, &[])?;
            }
            CLSE => {
                connection.send(CLSE, LOCAL_ID, remote, &[])?;
                return Ok(json!({"exit_code": parser.finish(shell_v2)?}));
            }
            _ => return Err(AdbError::new("protocol", "Unexpected ADB terminal packet")),
        }
    }
}

fn authenticate(connection: &Connection, key: &Path) -> Result<(bool, usize)> {
    // Request protocol 1.0 so every packet carries a checksum, including on legacy Buildroot adbd.
    connection.send(
        CNXN,
        0x0100_0000,
        MAX_PAYLOAD as u32,
        b"host::features=shell_v2;\0",
    )?;
    let start = Instant::now();
    let mut auth = 0;
    loop {
        if start.elapsed() > Duration::from_secs(30) {
            return Err(AdbError::new(
                "unauthorized",
                "ADB authentication timed out; unlock the device and approve this computer",
            ));
        }
        let Some(packet) = connection.receive()? else {
            continue;
        };
        match packet.command {
            CNXN => {
                let banner = String::from_utf8_lossy(&packet.payload);
                let shell_v2 = banner.split("features=").nth(1).is_some_and(|features| {
                    features
                        .split([',', ';', '\0'])
                        .any(|feature| feature == "shell_v2")
                });
                let max_payload = (packet.arg1 as usize).min(MAX_PAYLOAD);
                if max_payload < 64 {
                    return Err(AdbError::new(
                        "protocol",
                        "ADB negotiated an invalid maximum payload",
                    ));
                }
                return Ok((shell_v2, max_payload));
            }
            AUTH if packet.arg0 == 1 && auth == 0 => {
                connection.send(
                    AUTH,
                    2,
                    0,
                    &crate::keys::terminal_signature(key, &packet.payload)?,
                )?;
                auth += 1;
            }
            AUTH if packet.arg0 == 1 && auth == 1 => {
                event_log(
                    "Unlock the device and approve this computer's RSA fingerprint",
                    None,
                )?;
                connection.send(AUTH, 3, 0, &crate::keys::terminal_public_key(key)?)?;
                auth += 1;
            }
            AUTH => {
                return Err(AdbError::new(
                    "unauthorized",
                    "Device rejected ADB authentication",
                ))
            }
            OKAY | WRTE | CLSE => {} // A previous interrupted connection may have stale packets.
            _ => {
                return Err(AdbError::new(
                    "protocol",
                    "Unexpected packet during ADB authentication",
                ))
            }
        }
    }
}

pub(crate) fn read_controls(
    mut input: impl BufRead,
    sender: mpsc::SyncSender<Result<AdbTerminalInput>>,
) {
    loop {
        let mut line = Vec::new();
        let result = std::io::BufRead::read_until(
            &mut (&mut input).take(MAX_CONTROL_BYTES + 1),
            b'\n',
            &mut line,
        );
        match result {
            Ok(0) => {
                let _ = sender.send(Ok(AdbTerminalInput::Close));
                return;
            }
            Ok(_) if line.len() as u64 > MAX_CONTROL_BYTES => {
                let _ = sender.send(Err(AdbError::invalid(
                    "Terminal control frame exceeds its size limit",
                )));
                return;
            }
            Ok(_) => {
                let result = serde_json::from_slice::<AdbTerminalInput>(&line)
                    .map_err(AdbError::from)
                    .and_then(|input| {
                        input.validate()?;
                        Ok(input)
                    });
                let finished = result.is_err() || matches!(result, Ok(AdbTerminalInput::Close));
                if sender.send(result).is_err() || finished {
                    return;
                }
            }
            Err(error) => {
                let _ = sender.send(Err(error.into()));
                return;
            }
        }
    }
}

fn queue_shell_frame(pending: &mut VecDeque<Vec<u8>>, id: u8, payload: &[u8], max_payload: usize) {
    let mut frame = Vec::with_capacity(5 + payload.len());
    frame.push(id);
    frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    frame.extend_from_slice(payload);
    for chunk in frame.chunks(max_payload) {
        pending.push_back(chunk.to_vec());
    }
}

pub(crate) fn window_size(cols: u16, rows: u16) -> Vec<u8> {
    format!("{rows}x{cols},0x0\0").into_bytes()
}

#[derive(Default)]
pub(crate) struct ShellParser {
    pending: Vec<u8>,
    pub(crate) exit_code: Option<u32>,
}
impl ShellParser {
    pub(crate) fn finish(&self, require_exit: bool) -> Result<Option<u32>> {
        if !self.pending.is_empty() {
            return Err(AdbError::new(
                "protocol",
                "ADB shell closed in the middle of a shell-v2 frame",
            ));
        }
        if require_exit && self.exit_code.is_none() {
            return Err(AdbError::new(
                "adb_shell_incomplete",
                "ADB shell-v2 stream closed without an exit-status frame",
            ));
        }
        Ok(self.exit_code)
    }
    pub(crate) fn accept(&mut self, bytes: &[u8]) -> Result<()> {
        self.accept_with(bytes, |_, bytes| emit_bytes(bytes))
    }
    pub(crate) fn accept_with(
        &mut self,
        bytes: &[u8],
        mut output: impl FnMut(u8, &[u8]) -> Result<()>,
    ) -> Result<()> {
        if self.pending.len() + bytes.len() > 2 * MAX_PAYLOAD + 10 {
            return Err(AdbError::new(
                "protocol",
                "ADB shell-v2 frame exceeds its size limit",
            ));
        }
        self.pending.extend_from_slice(bytes);
        while self.pending.len() >= 5 {
            let length = u32::from_le_bytes(
                self.pending[1..5]
                    .try_into()
                    .map_err(|_| AdbError::new("protocol", "Invalid shell-v2 header"))?,
            ) as usize;
            if length > MAX_PAYLOAD {
                return Err(AdbError::new(
                    "protocol",
                    "ADB shell-v2 payload exceeds its size limit",
                ));
            }
            if self.pending.len() < length + 5 {
                return Ok(());
            }
            match self.pending[0] {
                channel @ (1 | 2) => output(channel, &self.pending[5..length + 5])?,
                3 if (1..=4).contains(&length) => {
                    let mut code = [0; 4];
                    code[..length].copy_from_slice(&self.pending[5..length + 5]);
                    self.exit_code = Some(u32::from_le_bytes(code));
                }
                4 if length == 0 => {}
                _ => {
                    return Err(AdbError::new(
                        "protocol",
                        "Unexpected shell-v2 channel or exit frame",
                    ))
                }
            }
            self.pending.drain(..length + 5);
        }
        Ok(())
    }
}

pub(crate) fn emit_bytes(bytes: &[u8]) -> Result<()> {
    for chunk in bytes.chunks(16 * 1024) {
        emit(&WorkerMessage::Event {
            event: AdbEvent {
                kind: "terminal".into(),
                data: Some(STANDARD.encode(chunk)),
                text: None,
                phase: None,
                completed: None,
                total: None,
            },
        })?;
    }
    Ok(())
}
pub(crate) fn event_log(text: &str, phase: Option<&str>) -> Result<()> {
    let mut event = AdbEvent::text("log", text);
    event.phase = phase.map(str::to_owned);
    emit(&WorkerMessage::Event { event })
}
fn usb_error(error: rusb::Error) -> AdbError {
    crate::usb::describe_error(error, "ADB terminal USB")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn input_and_resize_frames_preserve_bytes_and_can_cross_usb_boundaries() {
        let mut queued = VecDeque::new();
        queue_shell_frame(&mut queued, 0, &[3, 0, 255], 6);
        assert_eq!(
            queued.into_iter().flatten().collect::<Vec<_>>(),
            [0, 3, 0, 0, 0, 3, 0, 255]
        );
        assert_eq!(window_size(120, 40), b"40x120,0x0\0");
        let mut parser = ShellParser::default();
        parser.accept(&[3, 1, 0]).unwrap();
        parser.accept(&[0, 0, 7]).unwrap();
        assert_eq!(parser.exit_code, Some(7));
        assert!(parser.pending.is_empty());
        assert!(parser.accept(&[1, 255, 255, 255, 255]).is_err());
    }

    #[test]
    fn packet_header_checksum_and_payload_limits_are_verified() {
        let encoded = PacketHeader::encode(WRTE, 17, 5, &[3, 0, 255]).unwrap();
        let packet = PacketHeader::decode(&encoded)
            .unwrap()
            .packet(vec![3, 0, 255])
            .unwrap();
        assert_eq!((packet.command, packet.arg0, packet.arg1), (WRTE, 17, 5));
        assert!(PacketHeader::decode(&encoded)
            .unwrap()
            .packet(vec![3, 0, 254])
            .is_err());
        let mut wrong_magic = encoded;
        wrong_magic[20] ^= 1;
        assert!(PacketHeader::decode(&wrong_magic).is_err());
        let mut oversized = encoded;
        oversized[12..16].copy_from_slice(&((MAX_PAYLOAD + 1) as u32).to_le_bytes());
        assert!(PacketHeader::decode(&oversized).is_err());
        assert!(PacketHeader::encode(WRTE, 1, 2, &vec![0; MAX_PAYLOAD + 1]).is_err());
    }

    #[test]
    fn fragmented_reads_and_writes_accumulate_without_restart_or_zero_progress() {
        let input = b"fragmented";
        let mut offset = 0;
        let mut output = vec![0; input.len()];
        read_fully(&mut output, |buffer| {
            let count = buffer.len().min(2);
            buffer[..count].copy_from_slice(&input[offset..offset + count]);
            offset += count;
            Ok(count)
        })
        .unwrap();
        assert_eq!(output, input);
        let mut written = Vec::new();
        write_fully(input, |buffer| {
            let count = buffer.len().min(3);
            written.extend_from_slice(&buffer[..count]);
            Ok(count)
        })
        .unwrap();
        assert_eq!(written, input);
        assert!(read_fully(&mut [0; 1], |_| Ok(0)).is_err());
        assert!(write_fully(input, |_| Ok(0)).is_err());
        let mut calls = 0;
        let result = read_fully(&mut [0; 4], |buffer| {
            calls += 1;
            if calls == 1 {
                buffer[0] = 7;
                Ok(1)
            } else {
                Err(AdbError::new("timeout", "Partial packet timeout"))
            }
        });
        assert_eq!(result.unwrap_err().code, "timeout");
        assert_eq!(calls, 2);
    }

    #[test]
    fn writes_wait_for_one_acknowledgement_before_the_next_packet() {
        let mut window = WriteWindow::default();
        let mut pending = VecDeque::from([vec![1], vec![2]]);
        assert_eq!(window.next(&mut pending), Some(vec![1]));
        assert_eq!(window.next(&mut pending), None);
        window.acknowledge().unwrap();
        assert_eq!(window.next(&mut pending), Some(vec![2]));
        window.acknowledge().unwrap();
        assert!(window.acknowledge().is_err());
    }

    #[test]
    fn terminal_controls_are_bounded_before_they_reach_usb() {
        assert!(AdbTerminalInput::Input {
            data: "AwD/".into()
        }
        .validate()
        .is_ok());
        assert!(AdbTerminalInput::Input {
            data: "not base64".into()
        }
        .validate()
        .is_err());
        assert!(AdbTerminalInput::Input {
            data: STANDARD.encode(vec![0; 16 * 1024 + 1])
        }
        .validate()
        .is_err());
        assert!(AdbTerminalInput::Resize { cols: 0, rows: 24 }
            .validate()
            .is_err());
    }

    #[test]
    fn shell_v2_requires_exit_status_but_legacy_can_close_without_one() {
        let parser = ShellParser::default();
        assert_eq!(
            parser.finish(true).unwrap_err().code,
            "adb_shell_incomplete"
        );
        assert_eq!(parser.finish(false).unwrap(), None);
        let mut parser = ShellParser::default();
        parser.accept(&[3, 1, 0, 0, 0, 7]).unwrap();
        assert_eq!(parser.finish(true).unwrap(), Some(7));
        parser.accept(&[1, 2]).unwrap();
        assert_eq!(parser.finish(true).unwrap_err().code, "protocol");
    }
}
